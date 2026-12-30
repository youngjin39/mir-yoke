//! `mir-init account`: one profile folder, the fixed rule for a computer that has settings, and the
//! way back. No test names a folder of the account that runs it.

#[path = "../src/digest.rs"]
mod digest;

use handoff_packet::{
    account_profile::{
        Homes, Plan, Request, Restore, State, System, apply, apply_with, plan, restore,
    },
    windows_path,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tempfile::TempDir;

#[cfg(unix)]
use std::os::unix::fs::symlink;

/// Stands for a value that must never be printed.
const MARKER: &str = "zq-value-of-a-person";

/// A computer in a temporary folder: a profile, the home of an account, and things beside them.
struct Computer {
    _temp: TempDir,
    root: PathBuf,
    system: System,
    host: Option<String>,
    values: BTreeMap<String, String>,
    take: BTreeSet<String>,
}

impl Computer {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = windows_path::canonical(temp.path()).unwrap();
        fs::create_dir_all(root.join("home")).unwrap();
        fs::create_dir_all(root.join("profile")).unwrap();
        fs::write(root.join("beside"), "not touched\n").unwrap();
        Self {
            _temp: temp,
            root,
            system: if cfg!(windows) {
                System::Windows
            } else {
                System::Macos
            },
            host: None,
            values: BTreeMap::new(),
            take: BTreeSet::new(),
        }
    }

    /// With a `profile.toml` that has `body` below its schema line, and further files.
    fn with(body: &str, files: &[(&str, &str)]) -> Self {
        let computer = Self::new();
        computer.profile(body, files);
        computer
    }

    fn profile(&self, body: &str, files: &[(&str, &str)]) {
        let text = format!("schema = \"mir.account-profile@1\"\n{body}");
        self.put("profile/profile.toml", &text);
        for (name, text) in files {
            self.put(&format!("profile/{name}"), text);
        }
    }

    fn put(&self, path: &str, text: &str) {
        let path = self.root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.root.join(path)).unwrap()
    }

    /// Windows has no modes, so there is nothing to compare.
    fn has_mode(&self, path: &str, expected: u32) {
        let about = fs::metadata(self.root.join(path)).unwrap();
        assert!(
            [None, Some(expected)].contains(&mode(&about)),
            "{path}: {about:?}"
        );
    }

    /// On Windows a file is read-only or not.
    fn chmod(&self, path: &str, mode: u32) {
        let path = self.root.join(path);
        let mut rights = fs::metadata(&path).unwrap().permissions();
        #[cfg(unix)]
        std::os::unix::fs::PermissionsExt::set_mode(&mut rights, mode);
        #[cfg(windows)]
        rights.set_readonly(mode & 0o200 == 0);
        fs::set_permissions(path, rights).unwrap();
    }

    fn homes(&self) -> Homes {
        let home = self.root.join("home");
        Homes {
            claude: home.join(".claude"),
            codex: home.join(".codex"),
            mir: home.join(".mir"),
            state: home.join(".local/state/mir"),
            home,
        }
    }

    fn request(&self) -> Request {
        Request {
            profile: self.root.join("profile"),
            system: self.system,
            host: self.host.clone(),
            values: self.values.clone(),
            take: self.take.clone(),
            homes: self.homes(),
            unlisted: false,
        }
    }

    fn plan(&self) -> Plan {
        plan(&self.request()).unwrap()
    }

    fn refusal(&self) -> String {
        plan(&self.request()).unwrap_err().to_string()
    }

    fn apply(&self) -> Plan {
        let plan = self.plan();
        apply(&plan).unwrap();
        plan
    }

    /// The state of each unit by its id.
    fn states(&self) -> Vec<(String, State)> {
        states(&self.plan())
    }

    fn restore(&self, take: &[&str], apply: bool) -> Restore {
        Restore {
            homes: self.homes(),
            backup: None,
            take: take.iter().map(|id| (*id).to_owned()).collect(),
            apply,
        }
    }

    /// Every entry below the root with its mode and digest, without the state folder.
    fn listing(&self) -> BTreeMap<String, String> {
        let mut all = listing(&self.root);
        all.retain(|path, _| !path.starts_with("home/.local"));
        all
    }

    /// Runs the program. Its folders are named by options, and the variables that name a home lead
    /// to a folder that must stay missing.
    fn run(&self, arguments: &[&str]) -> Output {
        let trap = self.root.join("trap");
        let output = Command::new(env!("CARGO_BIN_EXE_mir-init"))
            .current_dir(&self.root)
            .env("HOME", &trap)
            .env("USERPROFILE", &trap)
            .env("CLAUDE_CONFIG_DIR", trap.join("claude"))
            .env("CODEX_HOME", trap.join("codex"))
            .arg("account")
            .args(arguments)
            .arg("--home")
            .arg(self.root.join("home"))
            .output()
            .unwrap();
        assert!(!trap.exists(), "a folder of the environment was used");
        output
    }
}

fn mode(about: &fs::Metadata) -> Option<u32> {
    #[cfg(unix)]
    return Some(std::os::unix::fs::PermissionsExt::mode(&about.permissions()) & 0o777);
    #[cfg(windows)]
    return Some(about).and(None);
}

#[cfg(windows)]
fn symlink(target: impl AsRef<Path>, link: impl AsRef<Path>) -> io::Result<()> {
    let target = target.as_ref();
    if target.is_dir() {
        return std::os::windows::fs::symlink_dir(target, link);
    }
    std::os::windows::fs::symlink_file(target, link)
}

fn listing(root: &Path) -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            let about = fs::symlink_metadata(&path).unwrap();
            let name = path.strip_prefix(root).unwrap().to_str().unwrap();
            let name = name.replace('\\', "/");
            let content = if about.is_dir() {
                folders.push(path.clone());
                "folder".to_owned()
            } else if about.is_symlink() {
                format!("link to {}", fs::read_link(&path).unwrap().display())
            } else {
                digest::sha256(&fs::read(&path).unwrap())
            };
            let mode = mode(&about).unwrap_or(0);
            found.insert(name, format!("{mode:o} {content}"));
        }
    }
    found
}

/// A folder as a profile writes it: with `/` on every system.
fn written(folder: &Path) -> String {
    folder.to_str().unwrap().replace('\\', "/")
}

fn states(plan: &Plan) -> Vec<(String, State)> {
    let units = plan.units.iter();
    units.map(|unit| (unit.id.clone(), unit.state)).collect()
}

fn expected(states: &[(&str, State)]) -> Vec<(String, State)> {
    let states = states.iter();
    states
        .map(|(id, state)| ((*id).to_owned(), *state))
        .collect()
}

fn all_text(output: &Output) -> String {
    let text = [&output.stdout[..], &output.stderr[..]].concat();
    String::from_utf8(text).unwrap()
}

fn digest_of(output: &Output) -> String {
    let text = String::from_utf8(output.stdout.clone()).unwrap();
    let line = text.lines().find_map(|line| line.strip_prefix("plan: "));
    line.unwrap_or_else(|| panic!("{output:?}")).to_owned()
}

const RULES: &str = r#"
[[file]]
id = "rules"
source = "rules.md"
to = "claude"
path = "CLAUDE.md"
"#;
const CLAUDE: &str = r#"
[[settings]]
id = "claude"
source = "claude.json"
to = "claude"
path = "settings.json"
"#;
const CODEX: &str = r#"
[[settings]]
id = "codex"
source = "codex.toml"
to = "codex"
path = "config.toml"
"#;
const RULES_FILE: &str = "home/.claude/CLAUDE.md";
const CLAUDE_FILE: &str = "home/.claude/settings.json";
const CODEX_FILE: &str = "home/.codex/config.toml";

fn example() -> Computer {
    let mut computer = Computer::new();
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../templates/account-profile");
    for name in listing(&source).keys() {
        if source.join(name).is_file() {
            let text = fs::read_to_string(source.join(name)).unwrap();
            computer.put(&format!("profile/{name}"), &text);
        }
    }
    computer.system = System::current();
    computer
}

#[test]
fn a_fresh_home_gets_everything_and_a_second_run_writes_nothing() {
    let computer = example();
    let before = computer.listing();
    let output = computer.run(&["plan", "profile"]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(listing(&computer.root).len(), before.len(), "plan wrote");
    let digest = digest_of(&output);
    let output = computer.run(&["apply", "profile", "--plan", &digest]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");

    let home = written(&computer.root.join("home"));
    let notes = if cfg!(windows) {
        "Documents/notes"
    } else {
        "notes"
    };
    assert_eq!(
        computer.read(RULES_FILE),
        format!(
            "# Instructions for every project\n\n- Answer in English.\n- Read the project's own instructions first. They win where they are narrower.\n- Change what the task needs, and report what you did not check.\n- Notes of the owner are in `{0}/{notes}`.\n\n## Reviews\n\n- Before a review, read `{0}/.claude/policies/reviews.md`.\n",
            home
        )
    );
    assert_eq!(
        computer.read(RULES_FILE),
        computer.read("home/.codex/AGENTS.md")
    );
    let settings: Value = serde_json::from_str(&computer.read(CLAUDE_FILE)).unwrap();
    let editor = if cfg!(windows) { "notepad" } else { "vi" };
    assert_eq!(settings["env"], json!({"EDITOR": editor}));
    if cfg!(unix) {
        assert_eq!(
            settings["hooks"]["SessionStart"][0]["hooks"][0]["command"],
            format!("\"{home}/.claude/hooks/session-note.sh\"")
        );
        computer.has_mode("home/.claude/hooks/session-note.sh", 0o755);
    }
    // The order is that of the profile, with its layout.
    assert!(computer.read(CLAUDE_FILE).starts_with(
        "{\n  \"$schema\": \"https://json.schemastore.org/claude-code-settings.json\",\n  \"language\": \"English\",\n  \"permissions\": {\n    \"allow\": [\n      \"Bash(git status:*)\",\n"
    ));
    computer.has_mode(RULES_FILE, 0o644);
    computer.has_mode(CLAUDE_FILE, 0o600);

    let applied = listing(&computer.root);
    let output = computer.run(&["plan", "profile", "--json"]);
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let units = report["units"].as_array().unwrap();
    assert!(units.len() > 10);
    // The hook of the profile is a shell script for the other systems.
    let expected = |unit: &Value| {
        let elsewhere = cfg!(windows) && unit["id"] == "hook-session-note";
        unit["state"] == if elsewhere { "skipped" } else { "same" }
    };
    assert!(units.iter().all(expected), "{report}");
    let digest = report["plan"].as_str().unwrap();
    let output = computer.run(&["apply", "profile", "--plan", digest]);
    assert_eq!(output.stdout, b"nothing to write\n", "{output:?}");
    assert_eq!(listing(&computer.root), applied);
}

#[test]
fn the_backup_is_private_and_nothing_else_is_written() {
    let computer = example();
    let before = listing(&computer.root);
    computer.put("home/other/own.txt", "own\n");
    computer.apply();
    let mut after = listing(&computer.root);
    after.retain(|path, _| !before.contains_key(path) && !path.starts_with("home/other"));
    let allowed = ["home/.claude", "home/.codex", "home/.local"];
    for path in after.keys() {
        assert!(allowed.iter().any(|home| path.starts_with(home)), "{path}");
    }
    for (path, about) in &before {
        assert_eq!(listing(&computer.root).get(path), Some(about), "{path}");
    }
    let state = "home/.local/state/mir/account-profile";
    let backups = after.keys().filter(|path| path.starts_with(state));
    let mut count = 0;
    for path in backups {
        let expected = if computer.root.join(path).is_dir() {
            0o700
        } else {
            0o600
        };
        computer.has_mode(path, expected);
        count += 1;
    }
    assert!(count >= 5, "{after:?}");
    let leftovers = after.keys().filter(|path| path.contains(".mir-account-"));
    assert_eq!(leftovers.count(), 0);
}

/// The rights as `icacls` of Windows names them, one entry in a line.
#[cfg(windows)]
#[test]
fn only_the_account_itself_may_open_a_backup() {
    let computer = example();
    computer.apply();
    let state = "home/.local/state/mir/account-profile";
    let account = Command::new("whoami").output().unwrap().stdout;
    let account = String::from_utf8(account).unwrap().trim().to_lowercase();
    let mut count = 0;
    for path in listing(&computer.root).keys() {
        if !path.starts_with(state) {
            continue;
        }
        let path = computer.root.join(path);
        let output = Command::new("icacls").arg(&path).output().unwrap();
        let text = String::from_utf8_lossy(&output.stdout).to_lowercase();
        let rights: Vec<_> = text.lines().filter(|line| line.contains(":(")).collect();
        assert_eq!(rights.len(), 1, "{text}");
        assert!(rights[0].contains(&format!("{account}:")), "{text}");
        assert!(rights[0].ends_with("(f)"), "{text}");
        // The outer folder takes nothing from the one above it.
        let inherited = rights[0].contains("(i)");
        assert!(!inherited || path != computer.root.join(state), "{text}");
        assert!(fs::metadata(&path).is_ok(), "{text}");
        count += 1;
    }
    assert!(count >= 5, "{count}");
}

#[test]
fn own_values_stay_and_missing_ones_are_added_in_place() {
    let computer = Computer::with(
        &format!("{RULES}{CLAUDE}"),
        &[
            ("rules.md", "# Rules\n"),
            (
                "claude.json",
                r#"{"model": "one", "language": "English", "ui": {"theme": "dark", "wide": true}, "permissions": {"allow": ["A", "B"], "deny": ["C"]}, "argv": ["x", "y"]}"#,
            ),
        ],
    );
    let own = "{\n\t\"zeta\": [1,   2],\n\t\"model\": \"two\",\n\t\"ui\": {\"theme\": \"light\"},\n\t\"permissions\": {\n\t\t\"allow\": [\n\t\t\t\"Own\",\n\t\t\t\"B\"\n\t\t]\n\t},\n\t\"argv\": [\"y\"],\n\t\"alpha\": {}\n}";
    computer.put(CLAUDE_FILE, own);
    computer.put(RULES_FILE, "# My own rules\n");
    computer.chmod(CLAUDE_FILE, 0o640);
    let plan = computer.apply();
    assert_eq!(
        states(&plan),
        expected(&[
            ("rules", State::Yours),
            ("claude:model", State::Yours),
            ("claude:language", State::Add),
            ("claude:ui.theme", State::Yours),
            ("claude:ui.wide", State::Add),
            ("claude:permissions.allow", State::Add),
            ("claude:permissions.deny", State::Add),
            // No list of entries by nature: a command line with a joined argument would be another one.
            ("claude:argv", State::Yours),
        ])
    );
    assert_eq!(computer.read(RULES_FILE), "# My own rules\n");
    assert_eq!(
        computer.read(CLAUDE_FILE),
        "{\n\t\"zeta\": [1,   2],\n\t\"model\": \"two\",\n\t\"ui\": {\"theme\": \"light\", \"wide\": true},\n\t\"permissions\": {\n\t\t\"allow\": [\n\t\t\t\"Own\",\n\t\t\t\"B\",\n\t\t\t\"A\"\n\t\t],\n\t\t\"deny\": [\n\t\t\t\"C\"\n\t\t]\n\t},\n\t\"argv\": [\"y\"],\n\t\"alpha\": {},\n\t\"language\": \"English\"\n}"
    );
    computer.has_mode(CLAUDE_FILE, 0o640);
}

#[test]
fn a_named_list_is_merged_by_entry() {
    let body = format!("{CODEX}lists = [\"tools.names\"]\n");
    let computer = Computer::with(
        &body,
        &[("codex.toml", "[tools]\nnames = [\"a\", \"b\"]\n")],
    );
    computer.put(
        CODEX_FILE,
        "[tools]\nnames = [\n  \"own\", # mine\n  \"b\",\n]\n",
    );
    computer.apply();
    assert_eq!(
        computer.read(CODEX_FILE),
        "[tools]\nnames = [\n  \"own\", # mine\n  \"b\",\n  \"a\",\n]\n"
    );
}

#[test]
fn an_added_entry_leaves_a_comment_where_it_is() {
    for (own, expected) in [
        (
            "n = [\n  \"o\", # mine\n]\n",
            "n = [\n  \"o\", # mine\n  \"a\",\n]\n",
        ),
        (
            "n = [\n  \"o\" # mine\n]\n",
            "n = [\n  \"o\", # mine\n  \"a\"\n]\n",
        ),
        (
            "n = [\"o\", # mine\n]\n",
            "n = [\"o\", # mine\n  \"a\",\n]\n",
        ),
        ("n = [\"o\"]\n", "n = [\"o\", \"a\"]\n"),
        ("n = []\n", "n = [\"a\"]\n"),
    ] {
        let body = format!("{CODEX}lists = [\"n\"]\n");
        let computer = Computer::with(&body, &[("codex.toml", "n = [\"a\"]\n")]);
        computer.put(CODEX_FILE, own);
        computer.apply();
        assert_eq!(computer.read(CODEX_FILE), expected);
    }
}

#[test]
fn a_new_profile_renews_what_nobody_changed_and_names_what_it_dropped() {
    let old = r#"{"model": "one", "gone": 1, "permissions": {"allow": ["A", "B"]}, "hooks": {"Stop": [{"hooks": [{"type": "command", "command": "a"}, {"type": "command", "command": "b"}]}]}}"#;
    let extra =
        "[[file]]\nid = \"extra\"\nsource = \"extra.md\"\nto = \"claude\"\npath = \"extra.md\"\n";
    let computer = Computer::with(
        &format!("{RULES}{extra}{CLAUDE}"),
        &[
            ("rules.md", "old\n"),
            ("extra.md", "extra\n"),
            ("claude.json", old),
        ],
    );
    computer.apply();
    computer.profile(
        &format!("{RULES}{CLAUDE}"),
        &[
            ("rules.md", "new\n"),
            (
                "claude.json",
                r#"{"model": "two", "permissions": {"allow": ["B"]}, "hooks": {"Stop": [{"hooks": [{"type": "command", "command": "b", "timeout": 9}]}]}}"#,
            ),
        ],
    );
    let plan = computer.apply();
    let after = expected(&[
        ("rules", State::Renew),
        ("claude:model", State::Renew),
        ("claude:permissions.allow", State::Same),
        ("claude:permissions.allow#left1", State::Left),
        ("claude:hooks.Stop#1", State::Renew),
        ("claude:hooks.Stop#left1", State::Left),
        ("claude:gone", State::Left),
        ("claude/extra.md", State::Left),
    ]);
    assert_eq!(states(&plan), after);
    assert_eq!(computer.read(RULES_FILE), "new\n");
    assert_eq!(computer.read("home/.claude/extra.md"), "extra\n");
    let settings: Value = serde_json::from_str(&computer.read(CLAUDE_FILE)).unwrap();
    assert_eq!(
        settings,
        json!({
            "model": "two",
            "gone": 1,
            "permissions": {"allow": ["A", "B"]},
            "hooks": {"Stop": [{"hooks": [
                {"type": "command", "command": "a"},
                {"type": "command", "command": "b", "timeout": 9},
            ]}]},
        })
    );
}

fn hook(command: &str) -> Value {
    json!({"type": "command", "command": command})
}

impl Computer {
    fn settings(&self) -> Value {
        serde_json::from_str(&self.read(CLAUDE_FILE)).unwrap()
    }

    fn taking(&mut self, ids: &[&str]) -> Plan {
        self.take = ids.iter().map(|id| (*id).to_owned()).collect();
        let plan = self.apply();
        self.take.clear();
        plan
    }
}

#[test]
fn a_leftover_is_removed_when_it_is_taken_and_a_restore_brings_it_back() {
    let extra = "[[file]]\nid = \"extra\"\nsource = \"extra.md\"\nto = \"claude\"\npath = \"more/extra.md\"\n";
    let old = json!({
        "gone": 1,
        "deep": {"er": {"x": 1}},
        "own": {"added": 1},
        "permissions": {"allow": ["A", "B", "C"], "deny": ["D"]},
        "hooks": {
            "Stop": [{"hooks": [hook("a"), hook("b")]}],
            "PreToolUse": [{"matcher": "Bash", "hooks": [hook("c")]}],
        },
    });
    let mut computer = Computer::with(
        &format!("{RULES}{extra}{CLAUDE}"),
        &[
            ("rules.md", "x\n"),
            ("extra.md", "extra\n"),
            ("claude.json", &old.to_string()),
        ],
    );
    computer.put(
        CLAUDE_FILE,
        "{\n  \"own\": {},\n  \"permissions\": {\n    \"allow\": [\n      \"Own\"\n    ]\n  }\n}\n",
    );
    let first = computer.read(CLAUDE_FILE);
    computer.apply();
    let new = json!({"hooks": {"Stop": [{"hooks": [hook("b")]}]}});
    computer.profile(
        &format!("{RULES}{CLAUDE}"),
        &[("claude.json", &new.to_string())],
    );
    let left = [
        "claude:hooks.Stop#left1",
        "claude:deep.er.x",
        "claude:gone",
        "claude:hooks.PreToolUse#left1",
        "claude:own.added",
        "claude:permissions.allow#left2",
        "claude:permissions.allow#left3",
        "claude:permissions.allow#left4",
        "claude:permissions.deny#left1",
        "claude/more/extra.md",
    ];
    let before = computer.states();
    let mut found: Vec<_> = (before.iter())
        .filter(|(_, state)| *state == State::Left)
        .map(|(id, _)| id.as_str())
        .collect();
    found.sort_unstable();
    let mut all = left;
    all.sort_unstable();
    assert_eq!(found, all);
    let applied = computer.listing();
    // Without a word nothing goes.
    computer.apply();
    assert_eq!(computer.listing(), applied);

    // One entry, one hook of two: the group and the list stay for the rest.
    computer.taking(&["claude:permissions.allow#left3", "claude:hooks.Stop#left1"]);
    let settings = computer.settings();
    assert_eq!(settings["permissions"]["allow"], json!(["Own", "A", "C"]));
    assert_eq!(settings["hooks"]["Stop"], json!([{"hooks": [hook("b")]}]));

    let rest: Vec<_> = (computer.states().into_iter())
        .filter(|(_, state)| *state == State::Left)
        .map(|(id, _)| id)
        .collect();
    let rest: Vec<_> = rest.iter().map(String::as_str).collect();
    let before = computer.listing();
    let plan = computer.taking(&rest);
    assert!(
        plan.units
            .iter()
            .all(|unit| unit.state != State::Left || unit.write)
    );
    // What the program made is gone with its content. The maps and the list of the person stay.
    assert_eq!(
        computer.settings(),
        json!({
            "own": {},
            "permissions": {"allow": ["Own"]},
            "hooks": {"Stop": [{"hooks": [hook("b")]}]},
        })
    );
    assert!(
        computer
            .read(CLAUDE_FILE)
            .starts_with(first.trim_end_matches("\n}\n"))
    );
    assert!(!computer.root.join("home/.claude/more/extra.md").exists());
    assert_eq!(computer.plan().count(State::Left), 0);

    restore(&computer.restore(&[], true)).unwrap();
    assert_eq!(computer.listing(), before);
    assert_eq!(computer.plan().count(State::Left), rest.len());
}

#[test]
fn a_leftover_that_was_changed_belongs_to_the_person() {
    let extra = RULES
        .replace("rules\"", "extra\"")
        .replace("CLAUDE.md", "extra.md");
    let old = json!({"a": 1, "hooks": {"Stop": [{"hooks": [hook("a")]}]}});
    let mut computer = Computer::with(
        &format!("{RULES}{extra}{CLAUDE}"),
        &[("rules.md", "x\n"), ("claude.json", &old.to_string())],
    );
    computer.apply();
    computer.profile(&format!("{RULES}{CLAUDE}"), &[("claude.json", "{}")]);
    let mut edited = computer.settings();
    edited["a"] = json!(2);
    edited["hooks"]["Stop"][0]["hooks"][0]["timeout"] = json!(9);
    computer.put(CLAUDE_FILE, &edited.to_string());
    computer.put("home/.claude/extra.md", "edited\n");
    let before = computer.listing();
    for id in ["claude:a", "claude:hooks.Stop#left1", "claude/extra.md"] {
        computer.take = [id.to_owned()].into();
        let refusal = computer.refusal();
        assert!(
            refusal.contains(id) && refusal.contains("a person has it"),
            "{refusal}"
        );
    }
    assert_eq!(computer.listing(), before);
}

#[test]
fn a_new_command_stands_beside_the_old_hook_and_replaces_it_in_one_step() {
    let hooks = |stop: &[&str]| {
        let stop: Vec<_> = stop.iter().map(|command| hook(command)).collect();
        json!({"hooks": {
            "PreToolUse": [{"matcher": "Edit", "hooks": [hook("guard")]}],
            "Stop": [{"hooks": stop}],
        }})
        .to_string()
    };
    let mut computer = Computer::with(CLAUDE, &[("claude.json", &hooks(&["old", "keep"]))]);
    computer.apply();
    computer.put("profile/claude.json", &hooks(&["new", "keep"]));
    let output = computer.run(&["plan", "profile"]);
    let text = all_text(&output);
    let id = "claude:hooks.Stop#left1";
    let pair = format!(
        "add      claude:hooks.Stop#1  claude/settings.json\nleft     {id}  claude/settings.json  (runs beside hooks.Stop#1; to replace it: --take '{id}')\n"
    );
    assert!(text.contains(&pair), "{text}");
    let digest = digest_of(&computer.run(&["plan", "profile", "--take", id]));
    let output = computer.run(&["apply", "profile", "--take", id, "--plan", &digest]);
    assert!(
        all_text(&output).contains(&format!("removed: {id}\n")),
        "{output:?}"
    );
    assert_eq!(
        computer.settings()["hooks"]["Stop"],
        json!([{"hooks": [hook("keep")]}, {"hooks": [hook("new")]}])
    );
    let states = computer.states();
    assert!(
        states.iter().all(|(_, state)| *state == State::Same),
        "{states:?}"
    );

    // A hook that the program put into the group of a person leaves that group behind.
    let own = json!({"hooks": {"Stop": [{"hooks": [{"command": "own", "timeout": 1}]}]}});
    let profile = json!({"hooks": {"Stop": [{"hooks": [hook("own")]}]}});
    computer = Computer::with(CLAUDE, &[("claude.json", &profile.to_string())]);
    computer.put(CLAUDE_FILE, &own.to_string());
    computer.taking(&["claude:hooks.Stop#1"]);
    computer.put("profile/claude.json", "{}");
    computer.taking(&[id]);
    assert_eq!(
        computer.settings(),
        json!({"hooks": {"Stop": [{"hooks": []}]}})
    );
}

#[test]
fn what_another_host_or_system_needs_is_no_leftover() {
    let file = "[[file]]\nid = \"only\"\nsource = \"only.md\"\nto = \"claude\"\npath = \"only.md\"\nhosts = [\"desk\"]\n";
    let body = format!(
        "{file}{CLAUDE}\n[settings.host]\ndesk = \"desk.json\"\n[values]\nfolder = \"any\"\n[host.desk.values]\nfolder = \"desk\"\n"
    );
    let common = json!({"hooks": {"Stop": [{"hooks": [hook("{{folder}}/a")]}]}});
    let desk = json!({"extra": "{{folder}}", "permissions": {"allow": ["D"]}});
    let mut computer = Computer::with(
        &body,
        &[
            ("only.md", "x\n"),
            ("claude.json", &common.to_string()),
            ("desk.json", &desk.to_string()),
        ],
    );
    computer.host = Some("desk".to_owned());
    computer.apply();
    computer.host = None;
    let ids = [
        "only",
        "claude:hooks.Stop#left1",
        "claude:extra",
        "claude:permissions.allow#left1",
    ];
    let states = computer.states();
    for id in ids {
        assert!(
            states.contains(&(id.to_owned(), State::Skipped)),
            "{id}: {states:?}"
        );
        computer.take = [id.to_owned()].into();
        assert!(computer.refusal().contains("this unit is skipped"));
    }
    assert_eq!(computer.plan_without_take().count(State::Left), 0);
    // An apply without the option changes nothing about that.
    computer.take.clear();
    computer.put(
        "profile/desk.json",
        &json!({"extra": 1, "more": 1}).to_string(),
    );
    computer.put(
        "profile/claude.json",
        &json!({"new": 1, "hooks": common["hooks"]}).to_string(),
    );
    computer.apply();
    let plan = computer.plan();
    assert!(plan.notes[0].contains("--host desk"));
    assert_eq!(states_of(&plan)["claude:extra"], State::Skipped);
    // Without its value the other host's hook cannot be compared, so it is not called a leftover.
    computer.put(
        "profile/desk.json",
        &json!({"extra": "{{unknown}}", "hooks": {"Stop": [{"hooks": [hook("z")]}]}}).to_string(),
    );
    let states = states_of(&computer.plan_without_take());
    assert_eq!(states["claude:hooks.Stop#left1"], State::Skipped);
    assert_eq!(states["claude:permissions.allow#left1"], State::Left);
}

#[test]
fn what_another_system_or_host_still_has_can_be_removed_here() {
    let body = format!(
        "{CLAUDE}\n[settings.system]\nlinux = \"other.json\"\n[settings.host]\nrack = \"other.json\"\ndesk = \"desk.json\"\n"
    );
    let stop = |command: &str| json!({"hooks": {"Stop": [{"hooks": [hook(command)]}]}}).to_string();
    let (old, new) = (stop("old"), stop("new"));
    let files = [
        ("claude.json", old.as_str()),
        ("other.json", &old),
        ("desk.json", "{}"),
    ];
    for host in [None, Some("desk".to_owned())] {
        let mut computer = Computer::with(&body, &files);
        computer.host = host;
        computer.apply();
        computer.put("profile/claude.json", &new);
        computer.taking(&["claude:hooks.Stop#left1"]);
        assert_eq!(computer.read(CLAUDE_FILE).matches("command\":").count(), 1);
        assert!(computer.read(CLAUDE_FILE).contains("new"));
    }
}

impl Computer {
    fn plan_without_take(&self) -> Plan {
        let mut request = self.request();
        request.take.clear();
        plan(&request).unwrap()
    }
}

fn states_of(plan: &Plan) -> BTreeMap<String, State> {
    states(plan).into_iter().collect()
}

#[test]
fn a_file_of_the_program_goes_when_nothing_is_left_in_it() {
    let files = [
        ("rules.md", "x\n"),
        ("claude.json", r#"{"a": {"b": 1}}"#),
        ("codex.toml", "[t]\na = 1\n"),
    ];
    let mut computer = Computer::with(&format!("{RULES}{CLAUDE}{CODEX}"), &files);
    computer.apply();
    // The profile no longer names the two settings files at all.
    computer.profile(RULES, &[]);
    let ids = ["claude/settings.json:a.b", "codex/config.toml:t.a"];
    let left = ids.map(|id| (id, State::Left));
    assert_eq!(computer.states()[1..], expected(&left));
    let before = computer.listing();
    computer.taking(&ids);
    assert!(!computer.root.join(CLAUDE_FILE).exists());
    assert!(!computer.root.join(CODEX_FILE).exists());
    assert_eq!(computer.states(), expected(&[("rules", State::Same)]));
    restore(&computer.restore(&[], true)).unwrap();
    assert_eq!(computer.listing(), before);
    // One that a person made stays, also when it is empty.
    let mut computer = Computer::with(CLAUDE, &files);
    computer.put(CLAUDE_FILE, "{}\n");
    computer.apply();
    computer.put("profile/claude.json", "{}");
    computer.taking(&["claude:a.b"]);
    assert_eq!(computer.settings(), json!({}));
}

#[test]
fn a_removal_from_a_toml_keeps_every_comment() {
    let body = format!("{CODEX}lists = [\"names\", \"line\"]\n");
    let old =
        "names = [\"a\", \"b\"]\nline = [\"a\", \"b\"]\nplain = 1\nnoted = 1\n[made]\nx = 1\n";
    let mut computer = Computer::with(&body, &[("codex.toml", old)]);
    computer.put(
        CODEX_FILE,
        "# top\nnames = [\n  \"own\", # mine\n]\nline = [\"own\"]\nkeep = 1 # why\n\n[own] # own\ny = '#' # \"no\"\n",
    );
    computer.apply();
    let noted = computer
        .read(CODEX_FILE)
        .replace("noted = 1", "noted = 1 # a person's");
    computer.put(CODEX_FILE, &noted);
    computer.put("profile/codex.toml", "names = [\"b\"]\n");
    computer.taking(&[
        "codex:names#left2",
        "codex:line#left2",
        "codex:line#left3",
        "codex:plain",
        "codex:made.x",
    ]);
    assert_eq!(
        computer.read(CODEX_FILE),
        "# top\nnames = [\n  \"own\", # mine\n  \"b\",\n]\nline = [\"own\"]\nkeep = 1 # why\nnoted = 1 # a person's\n\n[own] # own\ny = '#' # \"no\"\n"
    );
    let before = computer.listing();
    computer.take = ["codex:noted".to_owned()].into();
    assert!(computer.refusal().contains("comment of a person"));
    assert_eq!(computer.listing(), before);
    computer.put("profile/codex.toml", "a = 1\n");
    computer.taking(&["codex:names#left2"]);
    assert!(computer.read(CODEX_FILE).contains("\"own\", # mine\n]\n"));
}

#[test]
fn unlisted_names_what_the_profile_misses_and_no_value() {
    let more = r#"
[[file]]
id = "policy"
source = "rules.md"
to = "claude"
path = "policies/a.md"
[[not_carried]]
what = "things of this computer"
reason = "known"
covers = ["claude:known", "claude:hooks.Stop#covered.sh", "claude/policies/b", "claude/policies/covered.md", "claude:nothing.here", "codex:tab"]
"#;
    let profile = json!({"env": {"A": "1"}, "permissions": {"allow": ["Have"]}, "hooks": {"Stop": [{"hooks": [hook("have.sh")]}]}});
    let computer = Computer::with(
        &format!("{RULES}{more}{CLAUDE}{CODEX}"),
        &[
            ("rules.md", "x\n"),
            ("claude.json", &profile.to_string()),
            ("codex.toml", "a = 1\n"),
        ],
    );
    let own = json!({
        "env": {"A": MARKER, "B": MARKER},
        "top": MARKER,
        "known": {"x": MARKER, "y": 1},
        "permissions": {"allow": ["Have", MARKER, "More"], "deny": [MARKER]},
        "hooks": {
            "Stop": [{"hooks": [hook("have.sh"), hook(&format!("sh /x/own.sh {MARKER}")), hook("/x/covered.sh")]}],
            "Start": [{"matcher": MARKER, "hooks": [hook(&format!("curl https://example.org/{MARKER}"))]}],
        },
    });
    computer.put(CLAUDE_FILE, &own.to_string());
    computer.put(
        CODEX_FILE,
        &format!("table = \"{MARKER}\"\n[tab]\nx = 1\n[projects.\"{MARKER}\"]\ntrust_level = \"trusted\"\n[hooks.state]\ny = 1\n"),
    );
    for name in ["a.md", "b.md", "covered.md", "deep/no.md", ".DS_Store"] {
        computer.put(&format!("home/.claude/policies/{name}"), MARKER);
    }
    computer.put("home/.claude/history.jsonl", MARKER);
    symlink("a.md", computer.root.join("home/.claude/policies/link.md")).unwrap();
    let before = listing(&computer.root);
    let plain = computer.run(&["plan", "profile"]);
    assert!(!all_text(&plain).contains("unlisted"));
    let output = computer.run(&["plan", "profile", "--unlisted"]);
    let text = all_text(&output);
    assert!(!text.contains(MARKER), "{text}");
    assert_eq!(digest_of(&output), digest_of(&plain));
    assert_eq!(output.status.code(), plain.status.code());
    let found: Vec<_> = (text.lines())
        .filter_map(|line| line.strip_prefix("unlisted "))
        .collect();
    let wanted = [
        "claude:env.B",
        "claude:hooks.Start  (a hook without a script)",
        "claude:hooks.Stop#own.sh",
        "claude:permissions.allow  (2 entries)",
        "claude:permissions.deny  (1 entry)",
        "claude:top",
        // A part of a name covers nothing: `codex:tab` is another key, and so is `policies/b`.
        "codex:table",
        "claude/policies/b.md",
    ];
    let as_set = |lines: &[&str]| {
        lines
            .iter()
            .map(|line| (*line).to_owned())
            .collect::<BTreeSet<_>>()
    };
    assert_eq!(as_set(&found), as_set(&wanted), "{text}");
    assert!(
        text.contains("note: unlisted, but covered by not_carried: 5\n"),
        "{text}"
    );
    assert!(text.contains("note: the trust tables of Codex"), "{text}");
    let output = computer.run(&["plan", "profile", "--unlisted", "--json"]);
    assert!(!all_text(&output).contains(MARKER));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let things = report["unlisted"].as_array().unwrap();
    assert_eq!(things.len(), wanted.len());
    assert!(things.iter().all(|thing| thing["state"] == "unlisted"));
    assert_eq!(listing(&computer.root), before);
    // It is no unit: it cannot be taken, and an apply does not know the option.
    let output = computer.run(&["plan", "profile", "--take", "claude:top"]);
    assert_eq!(output.status.code(), Some(3));
    let output = computer.run(&["apply", "profile", "--unlisted", "--plan", "x"]);
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn what_has_a_state_is_not_unlisted() {
    let computer = Computer::with(
        CLAUDE,
        &[(
            "claude.json",
            r#"{"a": 1, "permissions": {"allow": ["A"]}, "ui": "x"}"#,
        )],
    );
    computer.put(CLAUDE_FILE, r#"{"ui": {"theme": 1}}"#);
    computer.apply();
    computer.put("profile/claude.json", r#"{"ui": "x"}"#);
    let mut request = computer.request();
    request.unlisted = true;
    let plan = plan(&request).unwrap();
    assert_eq!(plan.count(State::Left), 2);
    assert_eq!(plan.unlisted.unwrap().len(), 0);
}

#[test]
fn an_edit_after_an_apply_is_yours_until_it_is_taken() {
    let files = [
        ("rules.md", "profile\n"),
        ("claude.json", r#"{"model": "one"}"#),
    ];
    let mut computer = Computer::with(&format!("{RULES}{CLAUDE}"), &files);
    computer.apply();
    computer.put(RULES_FILE, "edited\n");
    computer.put(CLAUDE_FILE, r#"{"model": "edited"}"#);
    let yours = expected(&[("rules", State::Yours), ("claude:model", State::Yours)]);
    assert_eq!(states(&computer.apply()), yours);
    assert_eq!(computer.read(RULES_FILE), "edited\n");
    assert_eq!(computer.read(CLAUDE_FILE), r#"{"model": "edited"}"#);

    computer.take = ["claude:model".to_owned()].into();
    computer.apply();
    assert_eq!(computer.read(CLAUDE_FILE), r#"{"model": "one"}"#);
    assert_eq!(computer.read(RULES_FILE), "edited\n");
    computer.take = ["rules".to_owned()].into();
    computer.apply();
    assert_eq!(computer.read(RULES_FILE), "profile\n");
    // What was taken belongs to the program again.
    computer.take.clear();
    computer.put("profile/rules.md", "newer\n");
    assert_eq!(computer.states()[0].1, State::Renew);

    computer.take = ["rulez".to_owned()].into();
    assert!(computer.refusal().contains("--take rulez"));
}

#[test]
fn a_leaf_below_a_value_is_yours_and_can_be_taken() {
    let mut computer = Computer::with(
        &format!("{CLAUDE}{CODEX}"),
        &[
            (
                "claude.json",
                r#"{"ui": {"theme": "dark"}, "permissions": {"allow": ["A"]}}"#,
            ),
            ("codex.toml", "[ui]\ntheme = \"dark\"\n"),
        ],
    );
    computer.put(
        CLAUDE_FILE,
        r#"{"ui": "plain", "permissions": {"allow": "all"}}"#,
    );
    computer.put(CODEX_FILE, "ui = \"plain\"\n");
    let ids = [
        "claude:ui.theme",
        "claude:permissions.allow",
        "codex:ui.theme",
    ];
    assert_eq!(
        computer.states(),
        expected(&ids.map(|id| (id, State::Yours)))
    );
    computer.take = ids.map(str::to_owned).into();
    computer.apply();
    assert_eq!(
        computer.read(CLAUDE_FILE),
        r#"{"ui": {"theme": "dark"}, "permissions": {"allow": ["A"]}}"#
    );
    assert_eq!(computer.read(CODEX_FILE), "[ui]\ntheme = \"dark\"\n");
}

#[test]
fn an_apply_takes_only_the_plan_that_was_shown() {
    let computer = Computer::with(RULES, &[("rules.md", "one\n")]);
    computer.put(RULES_FILE, "own\n");
    let digest = digest_of(&computer.run(&["plan", "profile", "--take", "rules"]));
    let refused = |arguments: &[&str]| {
        let before = listing(&computer.root);
        let output = computer.run(arguments);
        assert_eq!(output.status.code(), Some(3), "{output:?}");
        assert_eq!(listing(&computer.root), before);
    };
    let call = ["apply", "profile", "--take", "rules", "--plan", &digest];
    // Other options, another file on the computer, another profile.
    refused(&["apply", "profile", "--plan", &digest]);
    computer.put(RULES_FILE, "own, changed\n");
    refused(&call);
    computer.put(RULES_FILE, "own\n");
    computer.put("profile/rules.md", "two\n");
    refused(&call);
    computer.put("profile/rules.md", "one\n");
    // Also a change of the profile that changes no write, such as a step for a person.
    let manual = "[[manual]]\nid = \"step\"\ntext = \"More.\"\n";
    computer.profile(&format!("{RULES}{manual}"), &[]);
    refused(&call);
    computer.profile(RULES, &[]);
    assert_eq!(computer.run(&call).status.code(), Some(0));
    assert_eq!(computer.read(RULES_FILE), "one\n");
}

#[test]
fn a_restore_puts_files_back_and_removes_what_was_missing() {
    let files = [("rules.md", "profile\n"), ("codex.toml", "a = 1\n")];
    let mut computer = Computer::with(&format!("{RULES}{CODEX}"), &files);
    computer.put(RULES_FILE, "own\n");
    computer.chmod(RULES_FILE, 0o600);
    let before = computer.listing();
    computer.take = ["rules".to_owned()].into();
    computer.apply();
    let applied = listing(&computer.root);

    let output = computer.run(&["restore"]);
    let text = all_text(&output);
    assert!(text.contains("put back      rules  "), "{text}");
    assert!(text.contains("remove        codex  "), "{text}");
    assert_eq!(listing(&computer.root), applied, "a listing wrote");

    let output = computer.run(&["restore", "--apply"]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(computer.listing(), before);
    // The receipt went back, too: the program knows of nothing that it wrote.
    computer.take.clear();
    assert_eq!(
        computer.states(),
        expected(&[("rules", State::Yours), ("codex:a", State::Add)])
    );
    let again = restore(&computer.restore(&[], true)).unwrap();
    assert_eq!(again.saved, None);
}

#[test]
fn a_restore_keeps_a_file_that_was_changed_since() {
    let computer = Computer::with(
        &format!("{RULES}{CODEX}"),
        &[("rules.md", "profile\n"), ("codex.toml", "a = 1\n")],
    );
    computer.apply();
    computer.put(CODEX_FILE, "a = 2\n");
    let listed = restore(&computer.restore(&[], false)).unwrap();
    let actions: Vec<_> = listed.files.iter().map(|file| file.1).collect();
    assert_eq!((actions, listed.kept), (vec!["remove", "changed since"], 1));
    let output = computer.run(&["restore", "--apply"]);
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    assert_eq!(computer.read(CODEX_FILE), "a = 2\n");
    assert!(!computer.root.join(RULES_FILE).exists());

    let done = restore(&computer.restore(&["codex"], true)).unwrap();
    assert!(!computer.root.join("home/.codex").exists());
    // What the restore replaced is in a backup of its own.
    let saved = done.saved.unwrap();
    let backup = format!("home/.local/state/mir/account-profile/backups/{saved}/0001");
    assert_eq!(computer.read(&backup), "a = 2\n");
}

#[test]
fn a_restore_goes_back_one_apply_after_the_other() {
    let computer = Computer::with(RULES, &[("rules.md", "one\n")]);
    let first = apply(&computer.plan()).unwrap().backup.unwrap();
    computer.put("profile/rules.md", "two\n");
    computer.apply();
    let mut request = computer.restore(&[], true);
    request.backup = Some(first);
    request.take = ["rules".to_owned()].into();
    let refusal = restore(&request).unwrap_err().to_string();
    assert!(refusal.contains("later apply"), "{refusal}");
    restore(&computer.restore(&[], true)).unwrap();
    assert_eq!(computer.read(RULES_FILE), "one\n");
    request.take.clear();
    restore(&request).unwrap();
    assert!(!computer.root.join("home/.claude").exists());

    request.homes.claude = computer.root.join("elsewhere");
    let refusal = restore(&request).unwrap_err().to_string();
    assert!(refusal.contains("another home folder"), "{refusal}");
    for name in ["../x", "20000101T000000Z"] {
        request.backup = Some(name.to_owned());
        assert!(restore(&request).is_err());
    }
}

#[test]
fn a_failing_write_puts_everything_back() {
    let files = [("rules.md", "profile\n"), ("codex.toml", "a = 1\n")];
    let mut computer = Computer::with(&format!("{RULES}{CODEX}"), &files);
    computer.put(RULES_FILE, "own\n");
    computer.take = ["rules".to_owned()].into();
    let before = computer.listing();
    // At each file in turn, the receipt being the last one.
    for name in ["CLAUDE.md", "config.toml", "receipt.json"] {
        let mut reached = false;
        let refusal = apply_with(&computer.plan(), |path| {
            if path.ends_with(name) {
                reached = true;
                return Err(io::Error::other("no space"));
            }
            Ok(())
        })
        .unwrap_err()
        .to_string();
        assert!(reached && refusal.contains("was put back"), "{refusal}");
        assert_eq!(computer.listing(), before, "{name}");
        let receipt = "home/.local/state/mir/account-profile/receipt.json";
        assert!(!computer.root.join(receipt).exists());
    }
    // The same with a folder that takes no file. A mode does not make one on Windows.
    if cfg!(windows) {
        return;
    }
    fs::create_dir(computer.root.join("home/.codex")).unwrap();
    computer.chmod("home/.codex", 0o555);
    let digest = digest_of(&computer.run(&["plan", "profile", "--take", "rules"]));
    let output = computer.run(&["apply", "profile", "--take", "rules", "--plan", &digest]);
    computer.chmod("home/.codex", 0o755);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(computer.read(RULES_FILE), "own\n");
    // Nothing is left that a restore could take for an apply.
    assert!(restore(&computer.restore(&[], false)).is_err());
}

#[test]
fn a_file_that_changes_during_an_apply_stops_it() {
    let files = [("rules.md", "profile\n"), ("codex.toml", "a = 1\n")];
    let computer = Computer::with(&format!("{RULES}{CODEX}"), &files);
    let plan = computer.plan();
    computer.put(CODEX_FILE, "b = 2\n");
    let refusal = apply(&plan).unwrap_err().to_string();
    assert!(refusal.contains("in the meantime"), "{refusal}");
    assert_eq!(computer.read(CODEX_FILE), "b = 2\n");
    assert!(!computer.root.join(RULES_FILE).exists());
}

#[test]
fn each_system_gets_its_own_parts() {
    let body = format!(
        "{}\n[[file]]\nid = \"script\"\nsource = \"script.sh\"\nto = \"mir\"\npath = \"script.sh\"\nsystems = [\"macos\", \"linux\"]\nmode = \"0755\"\n{CLAUDE}\n[settings.system]\nlinux = \"linux.json\"\nwindows = \"windows.json\"\n[values]\nshell = \"common\"\n[values.linux]\nshell = \"narrow\"\n[[manual]]\nid = \"step\"\ntext = \"Only there.\"\nsystems = [\"windows\"]\n",
        RULES.replace("CLAUDE.md\"", "CLAUDE.md\"\nexpand = true")
    );
    for (system, shell, editor, script, steps) in [
        (System::Macos, "common", "common", State::Add, 0),
        (System::Linux, "narrow", "linux", State::Add, 0),
        (System::Windows, "common", "windows", State::Skipped, 1),
    ] {
        let mut computer = Computer::with(
            &body,
            &[
                ("rules.md", "{{shell}}\n"),
                ("script.sh", "#!/bin/sh\n"),
                ("claude.json", r#"{"a": {"b": "common", "c": 1}}"#),
                ("linux.json", r#"{"a": {"b": "linux"}}"#),
                ("windows.json", r#"{"a": {"b": "windows"}}"#),
            ],
        );
        computer.system = system;
        let plan = computer.apply();
        assert_eq!(states(&plan)[1], ("script".to_owned(), script));
        assert_eq!(plan.manual.len(), steps);
        assert_eq!(computer.read(RULES_FILE), format!("{shell}\n"));
        let settings: Value = serde_json::from_str(&computer.read(CLAUDE_FILE)).unwrap();
        assert_eq!(settings, json!({"a": {"b": editor, "c": 1}}));
        assert!(
            computer
                .states()
                .iter()
                .all(|(_, state)| matches!(state, State::Same | State::Skipped))
        );
    }
}

#[test]
fn a_windows_path_is_written_with_slashes() {
    let body = RULES.replace("CLAUDE.md\"", "CLAUDE.md\"\nexpand = true");
    let mut computer = Computer::with(&body, &[("rules.md", "{{home}} {{claude_home}}\n")]);
    computer.system = System::Windows;
    let mut request = computer.request();
    request.homes.home = "C:\\Homes\\me".into();
    apply(&plan(&request).unwrap()).unwrap();
    let claude = written(&computer.homes().claude);
    let expected = format!("C:/Homes/me {claude}\n");
    assert_eq!(computer.read(RULES_FILE), expected);
}

#[test]
fn files_with_crlf_count_as_equal_and_keep_their_line_ends() {
    let computer = Computer::with(
        &format!("{RULES}{CLAUDE}{CODEX}"),
        &[
            ("rules.md", "one\r\ntwo\r\n"),
            ("claude.json", r#"{"a": 1}"#),
            ("codex.toml", "a = 1\n"),
        ],
    );
    computer.apply();
    assert_eq!(computer.read(RULES_FILE), "one\ntwo\n", "LF for a new file");
    computer.put(RULES_FILE, "one\r\ntwo\r\n");
    computer.put(CLAUDE_FILE, "{\r\n  \"own\": 1,\r\n  \"a\": 1\r\n}\r\n");
    computer.put(CODEX_FILE, "own = 1 # note\r\na = 1\r\n");
    assert!(
        computer
            .states()
            .iter()
            .all(|(_, state)| *state == State::Same)
    );
    computer.put("profile/rules.md", "one\nthree\n");
    computer.put("profile/claude.json", r#"{"a": 2, "b": {"c": 3}}"#);
    computer.put("profile/codex.toml", "a = 2\n[b]\nc = 3\n");
    computer.apply();
    assert_eq!(computer.read(RULES_FILE), "one\r\nthree\r\n");
    assert_eq!(
        computer.read(CLAUDE_FILE),
        "{\r\n  \"own\": 1,\r\n  \"a\": 2,\r\n  \"b\": {\r\n    \"c\": 3\r\n  }\r\n}\r\n"
    );
    assert_eq!(
        computer.read(CODEX_FILE),
        "own = 1 # note\r\na = 2\r\n\r\n[b]\r\nc = 3\r\n"
    );
}

#[test]
fn a_host_gets_its_sections_files_and_values() {
    let body = format!(
        "{}\n[[file]]\nid = \"only\"\nsource = \"only.md\"\nto = \"codex\"\npath = \"only.md\"\nhosts = [\"desk\"]\n{CLAUDE}\n[settings.host]\ndesk = \"desk.json\"\n[values]\nname = \"any\"\n[host.desk.values]\nname = \"desk\"\n",
        RULES.replace(
            "CLAUDE.md\"",
            "CLAUDE.md\"\nexpand = true\nhost_sections = { \"## Desk\" = [\"desk\"], \"## Rack\" = [\"rack\"] }"
        )
    );
    let text = "# Top {{name}}\n\n```\n## Desk\n```\n\n## Desk\n\ndesk only\n\n### Below\n\nmore\n\n## Every\n\nall\n\n## Rack\n\nrack only\n";
    let files = [
        ("rules.md", text),
        ("only.md", "only\n"),
        ("claude.json", r#"{"a": 1}"#),
        ("desk.json", r#"{"a": 2}"#),
    ];
    let mut computer = Computer::with(&body, &files);
    let plan = computer.apply();
    assert_eq!(states(&plan)[1], ("only".to_owned(), State::Skipped));
    assert_eq!(
        computer.read(RULES_FILE),
        "# Top any\n\n```\n## Desk\n```\n\n## Every\n\nall\n"
    );
    computer.host = Some("desk".to_owned());
    computer.apply();
    assert_eq!(
        computer.read(RULES_FILE),
        "# Top desk\n\n```\n## Desk\n```\n\n## Desk\n\ndesk only\n\n### Below\n\nmore\n\n## Every\n\nall\n"
    );
    assert_eq!(computer.read("home/.codex/only.md"), "only\n");
    assert!(computer.read(CLAUDE_FILE).contains("\"a\": 2"));
    // A forgotten --host would take the parts away again, so the plan says so.
    computer.host = None;
    assert!(computer.plan().notes[0].contains("--host desk"));
    computer.host = Some("dask".to_owned());
    assert!(computer.refusal().contains("no host dask"));

    computer.host = None;
    computer.put("profile/rules.md", "# Top\n");
    assert!(computer.refusal().contains("## Desk"));
}

#[test]
fn a_placeholder_without_a_value_is_named() {
    let body = RULES.replace("CLAUDE.md\"", "CLAUDE.md\"\nexpand = true");
    let files = [
        ("rules.md", "{{codex_home}} {{{x}} {{Not one}} {{city}}\n"),
        ("claude.json", r#"{"where": "in {{street}}"}"#),
    ];
    let mut computer = Computer::with(&format!("{body}{CLAUDE}"), &files);
    computer.values.insert("x".to_owned(), "X".to_owned());
    assert!(
        computer
            .refusal()
            .contains("rules.md: the placeholder city")
    );
    computer.values.insert("city".to_owned(), "Oslo".to_owned());
    assert!(
        computer
            .refusal()
            .contains("claude.json: the placeholder street")
    );
    computer
        .values
        .insert("street".to_owned(), "a \"b\"".to_owned());
    computer.apply();
    let codex = written(&computer.homes().codex);
    assert_eq!(
        computer.read(RULES_FILE),
        format!("{codex} {{X {{{{Not one}}}} Oslo\n")
    );
    let settings: Value = serde_json::from_str(&computer.read(CLAUDE_FILE)).unwrap();
    assert_eq!(settings["where"], "in a \"b\"");
    computer.values.insert("town".to_owned(), MARKER.to_owned());
    let refusal = computer.refusal();
    assert!(refusal.contains("--value town") && !refusal.contains(MARKER));
    // Without `expand` a file is taken as it is.
    let computer = Computer::with(RULES, &[("rules.md", "{{city}}\n")]);
    computer.apply();
    assert_eq!(computer.read(RULES_FILE), "{{city}}\n");
}

/// Runs `plan` in both forms and returns the text, which must hold no marker.
fn refused_text(computer: &Computer, case: &str) -> String {
    let before = listing(&computer.root);
    let mut text = String::new();
    for arguments in [&["plan", "profile"][..], &["plan", "profile", "--json"]] {
        let output = computer.run(arguments);
        assert_eq!(output.status.code(), Some(3), "{case}: {output:?}");
        assert!(output.stdout.is_empty(), "{case}");
        text = all_text(&output);
        assert!(!text.contains(MARKER), "{case}: {text}");
    }
    assert_eq!(listing(&computer.root), before);
    text
}

#[test]
fn a_profile_with_a_credential_is_refused_without_showing_it() {
    for name in [
        ".credentials.json",
        "deep/auth.json",
        "x.env",
        ".env.local",
        "a.pem",
        "B.KEY",
    ] {
        let computer = Computer::with(RULES, &[("rules.md", "x\n"), (name, "{}\n")]);
        let text = refused_text(&computer, name);
        assert!(text.contains(name), "{text}");
    }
    for (source, key) in [
        (json!({"env": {"MY_TOKEN": MARKER}}), "env.MY_TOKEN"),
        (json!({"a": {"clientSecret": MARKER}}), "a.clientSecret"),
        (json!({"api-key": MARKER}), "api-key"),
        (json!({"db": [{"password": MARKER}]}), "db.password"),
        (
            json!({"headers": {"Authorization": format!("Bearer {MARKER}")}}),
            "headers.Authorization",
        ),
        (
            json!({"MY_TOKEN": format!("{{{{name}}}}{MARKER}")}),
            "MY_TOKEN",
        ),
        (json!({"passwords": {"mail": 12345}}), "passwords.mail"),
    ] {
        let computer = Computer::with(CLAUDE, &[("claude.json", &source.to_string())]);
        let text = refused_text(&computer, key);
        assert!(text.contains("claude.json") && text.contains(key), "{text}");
        assert!(!text.contains("12345"), "{text}");
    }
    // In pieces, so that no text of this repository has the form of a credential.
    let long = "A1b2".repeat(12);
    for shape in [
        format!("sk{}{long}", "-ant-"),
        format!("ghp{}{long}", "_"),
        format!("xoxb{}{long}", "-"),
        format!("AKIA{}", "ABCDEFGH12345678"),
        format!("-----BEGIN {} KEY-----", "PRIVATE"),
        format!(
            "https://discord{}/api/webhooks/{}/{long}",
            ".com",
            "1".repeat(19)
        ),
        format!("https://hooks.slack{}/services/T0/B0/{long}", ".com"),
        format!("https://me:{MARKER}@example.org/x"),
    ] {
        // In a file that the profile names, in one that it does not name, and in profile.toml.
        let text = format!("first\n{shape} {MARKER}\n");
        let named = Computer::with(RULES, &[("rules.md", &text)]);
        assert!(refused_text(&named, &shape).contains("rules.md line 2"));
        let beside = Computer::with(RULES, &[("rules.md", "x\n"), ("notes.txt", &text)]);
        let shown = refused_text(&beside, &shape);
        assert!(shown.contains("notes.txt line 2") && !shown.contains(&shape));
        let value = format!("[values]\nx = '{shape} {MARKER}'\n");
        refused_text(&Computer::with(&value, &[]), &shape);
    }
}

#[test]
fn a_credential_key_takes_its_value_only_from_the_command_line() {
    let source = r#"{"env": {"MY_TOKEN": "{{mine}}", "OTHER_TOKEN": "${OTHER}", "MAX_TOKENS": "9"}, "needsToken": true}"#;
    let mut computer = Computer::with(CLAUDE, &[("claude.json", source)]);
    let argument = format!("mine={MARKER}");
    let arguments = ["plan", "profile", "--value", &argument];
    let output = computer.run(&arguments);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(!all_text(&output).contains(MARKER));
    let digest = digest_of(&output);
    let output = computer.run(&["apply", "profile", "--value", &argument, "--plan", &digest]);
    assert!(!all_text(&output).contains(MARKER));
    assert!(computer.read(CLAUDE_FILE).contains(MARKER));
    let receipt = computer.read("home/.local/state/mir/account-profile/receipt.json");
    assert!(!receipt.contains(MARKER));
    // The same key with the value in the profile is a credential in the profile.
    computer.profile(&format!("{CLAUDE}[values]\nmine = \"{MARKER}\"\n"), &[]);
    computer.values.clear();
    let text = refused_text(&computer, "declared");
    assert!(text.contains("the value mine"), "{text}");
}

#[test]
fn no_output_shows_a_value_of_the_computer() {
    let hook = json!({"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "from-profile"}]}]}, "model": "from-profile", "permissions": {"allow": ["from-profile"]}});
    let computer = Computer::with(
        &format!("{RULES}{CLAUDE}{CODEX}"),
        &[
            ("rules.md", "from-profile\n"),
            ("claude.json", &hook.to_string()),
            ("codex.toml", "a = \"from-profile\"\n"),
        ],
    );
    computer.put(RULES_FILE, MARKER);
    let own = json!({"model": MARKER, MARKER: 1, "permissions": {"allow": [MARKER]}, "hooks": {"Stop": [{"hooks": [{"command": MARKER}]}]}});
    computer.put(CLAUDE_FILE, &own.to_string());
    // Broken documents, whose parsers would quote the line.
    for broken in [
        format!("a = {MARKER}\n"),
        format!("a = 1\na = \"{MARKER}\"\n"),
    ] {
        computer.put(CODEX_FILE, &broken);
        for arguments in [&["plan", "profile"][..], &["plan", "profile", "--json"]] {
            let output = computer.run(arguments);
            assert_eq!(output.status.code(), Some(3), "{output:?}");
            let text = all_text(&output);
            assert!(
                !text.contains(MARKER) && !text.contains("from-profile"),
                "{text}"
            );
        }
    }
    let digest = digest_of(&computer.run(&["plan", "profile"]));
    let text = all_text(&computer.run(&["apply", "profile", "--plan", &digest]));
    assert!(text.contains("refused: codex"), "{text}");
    assert!(
        !text.contains(MARKER) && !text.contains("from-profile"),
        "{text}"
    );
}

#[test]
fn an_invalid_document_stays_as_it_is_and_the_rest_is_applied() {
    let files = [
        ("rules.md", "x\n"),
        ("claude.json", r#"{"a": 1}"#),
        ("codex.toml", "a = 1\n"),
    ];
    let deep = "[".repeat(200) + &"]".repeat(200);
    let deep = format!("{{\"d\": {deep}}}");
    for broken in [
        "{\"a\": 1,}",
        "{\"b\": 1, \"b\": 2}",
        "[]",
        "",
        "// note\n{}",
        &deep,
    ] {
        let computer = Computer::with(&format!("{RULES}{CLAUDE}{CODEX}"), &files);
        computer.put(CLAUDE_FILE, broken);
        computer.put(CODEX_FILE, "b = 1\nb = 2\n");
        let states = states(&computer.apply());
        let refused = [
            ("rules", State::Add),
            ("claude", State::Refused),
            ("codex", State::Refused),
        ];
        assert_eq!(states, expected(&refused), "{broken}");
        assert_eq!(computer.read(CLAUDE_FILE), broken);
        assert_eq!(computer.read(CODEX_FILE), "b = 1\nb = 2\n");
        assert_eq!(computer.read(RULES_FILE), "x\n");
    }
}

#[test]
fn a_link_is_refused_everywhere() {
    let files = [("rules.md", "profile\n"), ("codex.toml", "a = 1\n")];
    let policy = "[[file]]\nid = \"policy\"\nsource = \"rules.md\"\nto = \"claude\"\npath = \"policies/a.md\"\n";
    let computer = Computer::with(&format!("{RULES}{policy}{CODEX}"), &files);
    computer.put("elsewhere/own.md", "own\n");
    fs::create_dir_all(computer.root.join("home/.claude")).unwrap();
    symlink(
        computer.root.join("elsewhere/own.md"),
        computer.root.join(RULES_FILE),
    )
    .unwrap();
    symlink(
        computer.root.join("elsewhere"),
        computer.root.join("home/.claude/policies"),
    )
    .unwrap();
    // One that leads nowhere is a link, too.
    fs::create_dir_all(computer.root.join("home/.codex")).unwrap();
    symlink(
        computer.root.join("nowhere"),
        computer.root.join(CODEX_FILE),
    )
    .unwrap();
    let before = computer.listing();
    let refused = ["rules", "policy", "codex"].map(|id| (id, State::Refused));
    let plan = computer.apply();
    assert_eq!(states(&plan), expected(&refused));
    let details = plan.units.iter().map(|unit| unit.detail.as_deref());
    assert!(details.eq([Some("a link"); 3]));
    assert_eq!(computer.listing(), before);

    let computer = Computer::with(RULES, &files);
    fs::create_dir(computer.root.join("elsewhere")).unwrap();
    symlink(
        computer.root.join("elsewhere"),
        computer.root.join("home/.claude"),
    )
    .unwrap();
    assert!(computer.refusal().contains("Claude folder is a link"));

    let computer = Computer::with(RULES, &[]);
    computer.put("elsewhere.md", "x\n");
    symlink(
        computer.root.join("elsewhere.md"),
        computer.root.join("profile/rules.md"),
    )
    .unwrap();
    assert!(computer.refusal().contains("rules.md is a link"));
}

#[test]
fn a_read_only_file_and_a_large_file_stay() {
    let computer = Computer::with(RULES, &[("rules.md", "one\n")]);
    computer.apply();
    computer.put("profile/rules.md", "two\n");
    computer.chmod(RULES_FILE, 0o444);
    assert_eq!(computer.states(), expected(&[("rules", State::Refused)]));
    computer.chmod(RULES_FILE, 0o644);
    computer.put(RULES_FILE, &"x".repeat(1_048_577));
    assert_eq!(computer.states(), expected(&[("rules", State::Refused)]));
}

#[cfg(unix)]
#[test]
fn a_mode_of_the_profile_is_part_of_the_file() {
    let body = RULES.replace("CLAUDE.md\"", "CLAUDE.md\"\nmode = \"0755\"");
    let mut computer = Computer::with(&body, &[("rules.md", "x\n")]);
    computer.apply();
    computer.has_mode(RULES_FILE, 0o755);
    computer.chmod(RULES_FILE, 0o644);
    assert_eq!(computer.states(), expected(&[("rules", State::Yours)]));
    computer.take = ["rules".to_owned()].into();
    computer.apply();
    computer.has_mode(RULES_FILE, 0o755);
    computer.take.clear();
    computer.profile(&body.replace("0755", "0700"), &[]);
    assert_eq!(
        states(&computer.apply()),
        expected(&[("rules", State::Renew)])
    );
    computer.has_mode(RULES_FILE, 0o700);
}

#[test]
fn comments_order_and_unknown_tables_of_a_toml_survive() {
    let profile = "model = \"new\"\neffort = \"high\"\n[features]\nhooks = true\n[servers.docs]\nurl = \"u\"\n[servers.own]\nurl = \"v\"\n";
    let mut computer = Computer::with(CODEX, &[("codex.toml", profile)]);
    let own = "# My settings\nmodel   =  \"mine\"   # do not change\n\n# Trust\n[projects.\"a/b\"]\ntrust_level = \"trusted\"\n\n[hooks.state]\n\"x:y\" = { trusted_hash = \"1\" }\n\n[servers.own]  # mine\ncommand = \"c\"\nargs = [ \"-a\",\n  \"-b\" ]\n\n# The end\n";
    computer.put(CODEX_FILE, own);
    computer.apply();
    let expected = "# My settings\nmodel   =  \"mine\"   # do not change\neffort = \"high\"\n\n# Trust\n[projects.\"a/b\"]\ntrust_level = \"trusted\"\n\n[hooks.state]\n\"x:y\" = { trusted_hash = \"1\" }\n\n[servers.own]  # mine\ncommand = \"c\"\nargs = [ \"-a\",\n  \"-b\" ]\nurl = \"v\"\n\n[servers.docs]\nurl = \"u\"\n\n[features]\nhooks = true\n\n# The end\n";
    assert_eq!(computer.read(CODEX_FILE), expected);
    computer.take = ["codex:model".to_owned()].into();
    computer.apply();
    let taken = expected.replace("\"mine\" ", "\"new\" ");
    assert_eq!(computer.read(CODEX_FILE), taken);
}

#[test]
fn a_hook_is_added_once_and_a_group_of_a_person_stays() {
    let hook = |command: &str, timeout: u32| json!({"type": "command", "command": command, "timeout": timeout});
    let profile = json!({"hooks": {
        "PreToolUse": [
            {"matcher": "Bash", "hooks": [hook("have", 5), hook("lack", 5)]},
            {"matcher": "Edit", "hooks": [hook("have", 5)]},
        ],
        "Stop": [{"matcher": "*", "hooks": [hook("stop", 5), hook("other", 5), hook("stop", 5)]}],
    }});
    let own = json!({"hooks": {
        "PreToolUse": [{"matcher": "Bash", "hooks": [hook("mine", 1), hook("have", 5)]}],
        "Stop": [{"hooks": [hook("stop", 5), hook("other", 60)]}],
    }});
    let computer = Computer::with(CLAUDE, &[("claude.json", &profile.to_string())]);
    computer.put(CLAUDE_FILE, &own.to_string());
    let plan = computer.apply();
    assert_eq!(
        states(&plan),
        expected(&[
            ("claude:hooks.PreToolUse#1", State::Same),
            ("claude:hooks.PreToolUse#2", State::Add),
            ("claude:hooks.PreToolUse#3", State::Add),
            ("claude:hooks.Stop#1", State::Same),
            ("claude:hooks.Stop#2", State::Change),
        ])
    );
    let settings: Value = serde_json::from_str(&computer.read(CLAUDE_FILE)).unwrap();
    assert_eq!(
        settings,
        json!({"hooks": {
            "PreToolUse": [
                {"matcher": "Bash", "hooks": [hook("mine", 1), hook("have", 5)]},
                {"matcher": "Bash", "hooks": [hook("lack", 5)]},
                {"matcher": "Edit", "hooks": [hook("have", 5)]},
            ],
            "Stop": [{"hooks": [hook("stop", 5), hook("other", 5)]}],
        }})
    );
    let written = states(&computer.plan()).into_iter();
    assert!(
        written
            .map(|(_, state)| state)
            .all(|state| state != State::Add)
    );
}

/// One hook in two forms runs twice. When only its matcher or its time limit is another one, the form
/// of the profile takes the place of the old one.
#[test]
fn a_hook_with_another_matcher_or_time_limit_is_changed() {
    let hook = |command: &str, timeout: u32| json!({"type": "command", "command": command, "timeout": timeout});
    let group = |matcher: &str, hooks: &[Value]| json!({"matcher": matcher, "hooks": hooks});
    let on = |groups: Value| json!({"hooks": {"PreToolUse": groups}});
    let guard = || hook("guard", 5);
    let own_detail = json!({"type": "command", "command": "guard", "async": true});
    let plain = json!({"type": "command", "command": "guard"});
    for (own, wanted, expected, after) in [
        // Another matcher, and none.
        (
            json!([group("Bash", &[guard()])]),
            json!([group("Bash|Monitor", &[guard()])]),
            vec![State::Change],
            json!([group("Bash|Monitor", &[guard()])]),
        ),
        (
            json!([group("Bash", &[guard()])]),
            json!([{"hooks": [hook("guard", 9)]}]),
            vec![State::Change],
            json!([{"hooks": [hook("guard", 9)]}]),
        ),
        // Only the time limit, in a group of a person.
        (
            json!([group("Bash", &[hook("own", 1), hook("guard", 60)])]),
            json!([group("Bash", &[guard()])]),
            vec![State::Change],
            json!([group("Bash", &[hook("own", 1), guard()])]),
        ),
        // A whole group moves and keeps its place.
        (
            json!([
                group("Bash", &[hook("a", 5), hook("b", 5)]),
                group("Edit", &[hook("own", 1)])
            ]),
            json!([group("Write", &[hook("a", 5), hook("b", 5)])]),
            vec![State::Change, State::Change],
            json!([
                group("Write", &[hook("a", 5), hook("b", 5)]),
                group("Edit", &[hook("own", 1)])
            ]),
        ),
        // A hook of a person in the same group keeps its calls.
        (
            json!([group("Bash", &[hook("own", 1), guard(), hook("own2", 1)])]),
            json!([group("Edit", &[guard()])]),
            vec![State::Change],
            json!([
                group("Bash", &[hook("own", 1), hook("own2", 1)]),
                group("Edit", &[guard()])
            ]),
        ),
        // No empty group stays behind.
        (
            json!([group("Bash", &[hook("a", 5), hook("b", 5)])]),
            json!([
                group("Write", &[hook("b", 5)]),
                group("Edit", &[hook("a", 5)])
            ]),
            vec![State::Change, State::Change],
            json!([
                group("Write", &[hook("b", 5)]),
                group("Edit", &[hook("a", 5)])
            ]),
        ),
        // The profile has the command for two matchers. The one that is there already is not taken away.
        (
            json!([group("Bash", &[guard()])]),
            json!([group("Edit", &[guard()]), group("Bash", &[guard()])]),
            vec![State::Add, State::Same],
            json!([group("Bash", &[guard()]), group("Edit", &[guard()])]),
        ),
        (
            json!([group("Bash|Edit", &[guard()])]),
            json!([group("Bash", &[guard()]), group("Edit", &[guard()])]),
            vec![State::Change, State::Add],
            json!([group("Bash", &[guard()]), group("Edit", &[guard()])]),
        ),
        // Two on the computer: nobody can say which one is meant.
        (
            json!([group("Bash", &[guard()]), group("Edit", &[guard()])]),
            json!([group("Bash|Edit", &[guard()])]),
            vec![State::Add],
            json!([
                group("Bash", &[guard()]),
                group("Edit", &[guard()]),
                group("Bash|Edit", &[guard()])
            ]),
        ),
        // Another detail is a person's.
        (
            json!([group("Bash", std::slice::from_ref(&own_detail))]),
            json!([group("Bash", std::slice::from_ref(&plain))]),
            vec![State::Yours],
            json!([group("Bash", std::slice::from_ref(&own_detail))]),
        ),
    ] {
        let computer = Computer::with(CLAUDE, &[("claude.json", &on(wanted.clone()).to_string())]);
        computer.put(CLAUDE_FILE, &on(own.clone()).to_string());
        let plan = computer.apply();
        let found: Vec<_> = plan.units.iter().map(|unit| unit.state).collect();
        assert_eq!(found, expected, "{own} -> {wanted}");
        assert_eq!(computer.settings(), on(after), "{own} -> {wanted}");
        let again = computer.states();
        let still = |state: &State| matches!(state, State::Same | State::Yours);
        assert!(again.iter().all(|(_, state)| still(state)), "{again:?}");
        // The way back brings the old one again, byte for byte.
        if found.iter().any(|state| !still(state)) {
            restore(&computer.restore(&[], true)).unwrap();
        }
        assert_eq!(computer.read(CLAUDE_FILE), on(own).to_string());
    }

    // After an earlier apply the receipt goes along: the old form is no leftover.
    let first = on(json!([group("Bash", &[guard()])]));
    let next = on(json!([group("Bash|Monitor", &[guard()])]));
    let computer = Computer::with(CLAUDE, &[("claude.json", &first.to_string())]);
    computer.apply();
    computer.put("profile/claude.json", &next.to_string());
    let text = all_text(&computer.run(&["plan", "profile", "--unlisted"]));
    let line = "change   claude:hooks.PreToolUse#1  claude/settings.json  (takes the place of the same command with another matcher or time limit)\n";
    assert!(text.contains(line), "{text}");
    assert!(
        text.contains(" 0 left,") && text.contains("0 unlisted"),
        "{text}"
    );
    computer.apply();
    assert_eq!(computer.settings(), next);
    computer.put("profile/claude.json", "{}");
    assert_eq!(
        computer.states(),
        expected(&[("claude:hooks.PreToolUse#left1", State::Left)])
    );
}

#[test]
fn the_profile_is_read_strictly() {
    let file = |line: &str| format!("{RULES}{line}\n");
    for (body, reason) in [
        ("unknown = 1\n".to_owned(), "unknown key unknown"),
        (file("own = 1"), "file 1: unknown key own"),
        (file("mode = \"0777\""), "mode has no valid value"),
        (file("systems = [\"beos\"]"), "systems has no valid value"),
        (file("expand = \"yes\""), "expand has no valid value"),
        (
            file("host_sections = { Desk = [\"d\"] }"),
            "no Markdown heading",
        ),
        (
            RULES.replace("\"CLAUDE.md", "\"../CLAUDE.md"),
            "path must be relative",
        ),
        (
            RULES.replace("\"CLAUDE.md", "\"/CLAUDE.md"),
            "path must be relative",
        ),
        (
            RULES.replace("\"CLAUDE.md", "\"a\\\\CLAUDE.md"),
            "path must be relative",
        ),
        (
            RULES.replace("\"CLAUDE.md", "\"C:CLAUDE.md"),
            "path must be relative",
        ),
        (
            RULES.replace("\"rules.md", "\"../beside"),
            "path must be relative",
        ),
        (
            RULES.replace("\"rules.md", "\"none.md"),
            "none.md is missing",
        ),
        (
            RULES.replace("CLAUDE.md", ".credentials.json"),
            "credential file",
        ),
        (RULES.replace("CLAUDE.md", "settings.json"), "[[settings]]"),
        (
            RULES.replace("\"claude\"", "\"root\""),
            "to has no valid value",
        ),
        (format!("{RULES}{RULES}"), "id rules is repeated"),
        (
            format!("{RULES}{}", RULES.replace("\"rules\"", "\"b\"")),
            "already writes",
        ),
        (
            "[values]\nhome = \"x\"\n".to_owned(),
            "home cannot be the name",
        ),
        (
            "[[manual]]\nid = \"a\"\ntext = \"a\\nb\"\n".to_owned(),
            "text has no valid value",
        ),
        (CODEX.to_owned(), "codex.toml: the table projects"),
        (
            CODEX.replace("codex.toml", "hooks.toml"),
            "hooks.toml: the table hooks",
        ),
        (
            CODEX.replace("codex.toml", "bad.toml"),
            "bad.toml: not valid TOML (line 2)",
        ),
        (
            CLAUDE.to_owned(),
            "claude.json: hooks.Stop does not have the form",
        ),
    ] {
        let computer = Computer::with(
            &body,
            &[
                ("rules.md", "x\n"),
                ("codex.toml", "[projects.a]\ntrust_level = \"trusted\"\n"),
                ("hooks.toml", "[hooks.state]\na = 1\n"),
                ("bad.toml", "a = 1\nb = \n"),
                ("claude.json", r#"{"hooks": {"Stop": ["x"]}}"#),
            ],
        );
        let refusal = computer.refusal();
        assert!(refusal.contains(reason), "{reason}: {refusal}");
    }
    let large = "x".repeat(1_048_577);
    let computer = Computer::with(RULES, &[("rules.md", "x\n"), ("large.txt", &large)]);
    assert!(computer.refusal().contains("large.txt is no readable file"));
    let computer = Computer::new();
    computer.put(
        "profile/profile.toml",
        "schema = \"mir.account-profile@2\"\n",
    );
    assert!(computer.refusal().contains("schema is not"));
}

#[test]
fn a_wrong_call_shows_the_usage_and_no_value() {
    let computer = Computer::with(RULES, &[("rules.md", "x\n")]);
    for arguments in [
        &["plan"][..],
        &["plan", "profile", "--plan", MARKER],
        &["apply", "profile"],
        &["restore", "--host", MARKER],
        &["plan", "profile", "--value", MARKER],
        &["remove"],
    ] {
        let output = computer.run(arguments);
        let text = all_text(&output);
        assert_eq!(output.status.code(), Some(2), "{text}");
        assert!(text.contains("usage: mir-init account plan"), "{text}");
        assert!(!text.contains(MARKER), "{text}");
    }
    let output = computer.run(&["--help"]);
    assert_eq!(output.status.code(), Some(0));
    assert!(output.stdout.starts_with(b"usage: mir-init account plan"));
}

#[test]
fn the_example_works_on_each_system_and_beside_own_settings() {
    for system in System::ALL {
        let mut computer = example();
        computer.system = system;
        computer.put(CLAUDE_FILE, "{\n  \"language\": \"Norwegian\"\n}\n");
        let plan = computer.apply();
        assert_eq!(plan.count(State::Refused), 0);
        let language = plan
            .units
            .iter()
            .find(|unit| unit.id == "claude-settings:language");
        assert_eq!(language.unwrap().state, State::Yours);
        let settings: Value = serde_json::from_str(&computer.read(CLAUDE_FILE)).unwrap();
        assert_eq!(settings["language"], "Norwegian");
        assert_eq!(settings.get("hooks").is_none(), system == System::Windows);
        assert_eq!(computer.plan().count(State::Add), 0);
        assert_eq!(computer.plan().count(State::Renew), 0);
    }
}
