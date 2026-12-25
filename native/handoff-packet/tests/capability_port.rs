//! The recorded cases of the account installer (`mir capability`) against the native console.
//!
//! `tests/fixtures/capability_port/` holds what the Python program did: a start tree, a command,
//! and its output, program calls and file changes. The rules of the record are in `record.py`.
//! A red case is a fault of the program or of this runner, never a reason to change the record.
#![cfg(unix)]
#[allow(dead_code)]
#[path = "../src/digest.rs"]
mod digest;
#[path = "support/executable.rs"]
mod executable;
#[path = "support/shared_program.rs"]
mod shared_program;

use digest::sha256;
use handoff_packet::{
    mir_core::capabilities::{native::host_target, reader},
    python_json,
};
use regex::Regex;
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    os::unix::{
        fs::{MetadataExt, PermissionsExt, symlink},
        process::ExitStatusExt,
    },
    path::{Path, PathBuf},
    process::Command,
    sync::{Mutex, OnceLock},
};

type Tree = BTreeMap<String, Value>;

/// Cases in which the console differs from the record, each with the outcome that it has instead.
/// - The Python program ends an interrupted apply by the signal. The bridge ends normally and hands
///   the console a `KeyboardInterrupt`. The native writer (S6) ends by the signal and takes the row
///   away.
/// - The Python program ended with a `KeyError` when the receipt has a package that the
///   configuration does not declare. That is a refusal now, on purpose.
/// - An interrupt ends both programs by the signal. The Python program also printed where it was.
const DIFFERS: [(&str, i64, &str); 7] = [
    ("sync/interrupted", 1, "KeyboardInterrupt: \n"),
    ("writers/interrupted-attest", -2, ""),
    ("writers/interrupted-attest-apply", -2, ""),
    ("writers/interrupted-finalize", -2, ""),
    ("writers/interrupted-finalize-apply", -2, ""),
    ("unenrolled/undeclared-package", 1, UNDECLARED),
    ("enrolled/undeclared-package", 1, UNDECLARED),
];
const UNDECLARED: &str = "ERROR: the active provider has a package that this configuration does \
    not declare: mir-extra\n";
/// The generation marker names inodes. A case names its recipe, and the runner keeps it unread.
const MARKER: &str = "cap/.capability-generation.json";
/// An interpreter that shows that it was started.
const LOUD: &str = "echo 'Python started' >&2; exit 97\n";
const UNRECORDED: [&str; 5] = ["bin", "source.git", "calls.log", "faults", MARKER];

/// The whole status is native: the interpreter of these cases answers nothing.
#[test]
fn status() {
    for family in ["status", "unenrolled", "enrolled"] {
        compare(family, &recorded(family), &Console::with_python(LOUD));
    }
}
/// So is every preview.
#[test]
fn previews() {
    for family in ["check", "sync", "update", "previews"] {
        let mut cases = recorded(family);
        cases.retain(|case| strings(&case["argv"]).all(|word| word != "--apply"));
        compare(family, &cases, &Console::with_python(LOUD));
    }
}
#[test]
fn sync() {
    replay("sync");
}
#[test]
fn update() {
    replay("update");
}
/// The first writers: the whole of `attest` and `finalize`.
#[test]
fn attest_and_finalize() {
    for family in ["attest", "finalize", "writers"] {
        compare(family, &recorded(family), &Console::with_python(LOUD));
    }
}
/// What the native reading leaves to it, Python answers.
#[test]
fn what_python_still_answers() {
    let console = Console::with_python(LOUD);
    let run = |argv: Value, edit: Value| {
        console.run(
            &json!({"name": "", "remote": "A", "state": "active", "argv": argv,
            "edit": edit}),
        )
    };
    let edited = |path: &str, key: &str, value: Value| {
        let mut document = remote().states["active"][path].clone();
        document["json"][key] = value;
        json!({path: document})
    };
    let mut held = remote().sources.iter();
    let name = "A:config/capability-sources.json";
    let (sources, _) = held.find(|row| row.1.iter().any(|n| n == name)).unwrap();
    let sources = &mut serde_json::from_str::<Value>(sources).unwrap();
    for field in ["commands", "project_integrations"] {
        sources.as_object_mut().unwrap().remove(field);
    }
    sources["schema_version"] = json!(2);
    sources["plugins"]
        .as_object_mut()
        .unwrap()
        .remove("mir-mcp");
    sources["agents"]
        .as_object_mut()
        .unwrap()
        .remove("provider_local");
    for (_, pack) in sources["profiles"]["packs"].as_object_mut().unwrap() {
        pack.as_object_mut().unwrap().remove("commands");
    }
    let sources = json!({"mode": "644", "json": sources});
    let mut older = edited("cap/consumers.json", "schema_version", json!(2));
    let row = &mut older["cap/consumers.json"]["json"]["consumers"]["<root>/project"];
    row.as_object_mut().unwrap().remove("binding").unwrap();
    for (reason, argv, edit) in [
        (
            "a registry of the second form",
            json!(["status", "--json"]),
            edited("cap/consumers.json", "schema_version", json!(2)),
        ),
        (
            "a configuration of the second form",
            json!(["status", "--json"]),
            json!({"project/config/capability-sources.json": sources}),
        ),
        ("an enrollment of an older release", json!(["check"]), older),
        ("a writer", json!(["sync", "--apply"]), json!({})),
        (
            "a writer on an older configuration",
            json!(["finalize", "--apply"]),
            json!({"project/config/capability-sources.json": sources}),
        ),
    ] {
        let outcome = run(argv, edit);
        let shown = format!("{outcome}");
        assert!(shown.contains("Python started"), "{reason}: {shown}");
        assert_eq!(outcome["calls"], json!([]), "{reason}");
    }
    // The command line itself needs no Python.
    for argv in [
        json!(["--help"]),
        json!(["sync", "--help"]),
        json!(["status", "--none"]),
    ] {
        let shown = format!("{}", run(argv, json!({})));
        assert!(
            shown.contains("usage: mir capability") && !shown.contains("Python"),
            "{shown}"
        );
    }
}
/// A home with a generation marker has one kind of writer, the Python program. The native one asks
/// under the guard, gives it back and changes nothing.
#[test]
fn a_marked_home_goes_to_python() {
    for (phase, argv) in [
        ("stable", json!(["finalize", "--apply", "--after-restart"])),
        (
            "interrupted",
            json!(["attest", "--runtime", "claude-code", "--apply"]),
        ),
        ("busy", json!(["finalize", "--apply"])),
    ] {
        let case = json!({"name": "", "remote": "A", "state": "attested", "argv": argv,
            "edit": {}, "generation": phase});
        let outcome = Console::with_python(LOUD).run(&case);
        let told = outcome["stderr"].as_str().unwrap();
        assert!(told.starts_with("Python started\n"), "{phase}: {outcome}");
        assert_eq!(outcome["changes"], json!({}), "{phase}");
        assert_eq!(outcome["calls"], json!([]), "{phase}");
    }
}
/// While one program writes, the other one hears so. The stand-in of Claude, which the first one
/// asks under its guard, starts the second one.
#[test]
fn one_writer_at_a_time() {
    let (native, python) = (Console::new(), Console::python());
    let path = |console: &Console| {
        console
            .folder
            .path()
            .join("mir")
            .to_str()
            .unwrap()
            .to_owned()
    };
    for (first, second) in [(&native, &python), (&python, &native), (&native, &native)] {
        let script = format!(
            "#!/bin/sh\nif [ -z \"$MIR_SECOND\" ]; then\n  MIR_SECOND=1 '{}' capability finalize \
            --apply --after-restart --json > \"$MIR_CASE_ROOT/tmp/second\" 2>&1\n\
            fi\nexec \"$MIR_CASE_ROOT/bin/claude\" \"$@\"\n",
            path(second)
        );
        let case = json!({"name": "", "remote": "A", "state": "attested",
            "argv": ["finalize", "--apply", "--after-restart", "--json"],
            "edit": {"other": "dir 755", "other/claude": {"mode": "755", "text": script}},
            "env": {"PATH": "<root>/other:<root>/bin:/usr/bin:/bin"}});
        let outcome = first.run(&case);
        assert_eq!(outcome["exit"], 0, "{outcome}");
        let heard = &outcome["changes"]["tmp/second"]["text"];
        let active = "ERROR: another capability apply is active: <root>/cap/.apply.lock\n";
        assert_eq!(*heard, active, "{outcome}");
        assert!(outcome["changes"].get("cap/.apply.lock").is_none());
    }
}
/// The home leaves its place while a runtime answers: the writer does not follow.
#[test]
fn a_home_that_moves_is_not_written() {
    for (change, message) in [
        ("ln -s moved cap", "capability home is unsafe"),
        ("cp -R moved cap", "capability home identity changed"),
        (":", "capability home is missing"),
    ] {
        let script = format!(
            "#!/bin/sh\ncd \"$MIR_CASE_ROOT\"; [ -d moved ] || {{ mv cap moved; {change}; }}\n\
            exec \"$MIR_CASE_ROOT/bin/claude\" \"$@\"\n"
        );
        let words = "attest --runtime claude-code --observed-skill mir-core:run --observed-skill \
            mir-core:keep --observed-skill mir-extra:review --apply";
        let case = json!({"name": "", "remote": "A", "state": "synced",
            "argv": words.split(' ').collect::<Vec<_>>(),
            "edit": {"other": "dir 755", "other/claude": {"mode": "755", "text": script}},
            "env": {"PATH": "<root>/other:<root>/bin:/usr/bin:/bin", "CLAUDE_SESSION_ID": "new"}});
        let outcome = Console::with_python(LOUD).run(&case);
        assert_eq!(
            outcome["stderr"],
            format!("ERROR: {message}\n"),
            "{outcome}"
        );
        let state = &remote().states["synced"]["cap/active.json"];
        assert_eq!(outcome["changes"]["moved/active.json"], *state, "{message}");
        // The guard stays with the home that it belongs to.
        assert_eq!(
            outcome["changes"]["moved/.apply.lock"], "dir 755",
            "{message}"
        );
    }
}
/// The Python program must not start on what a native writer began, so a disk that refuses is a
/// refusal with the words of the system. The Python program ended with a traceback.
#[test]
fn a_disk_that_refuses() {
    let case = json!({"name": "", "remote": "A", "state": "attested",
        "argv": ["finalize", "--apply", "--after-restart"],
        "edit": {"project/.mir": "dir 555"}});
    let outcome = Console::with_python(LOUD).run(&case);
    let told = "ERROR: [Errno 13] Permission denied: '<root>/project/.mir'\n";
    assert_eq!(outcome["stderr"], told, "{outcome}");
    assert_eq!(outcome["changes"], json!({}));
}
/// An interrupt between the two files of `finalize`: the lock is active, the receipt is as before,
/// the guard is gone and the program ends by the signal. The records `after-a-stop-between-the-
/// files` hold what the next command says of that.
#[test]
fn a_stop_between_the_two_files() {
    const NAME: &str = "a_stop_between_the_two_files";
    if std::env::var_os("MIR_CASE_STOP").is_some() {
        return stop::between_the_files();
    }
    let program = std::env::current_exe().unwrap();
    let script = format!("exec '{}' --exact {NAME} --quiet\n", program.display());
    let case = json!({"name": "", "remote": "A", "state": "attested", "argv": ["finalize"],
        "edit": {}, "env": {"MIR_CASE_STOP": "1"}});
    let outcome = Console::with_program(&script).run(&case);
    assert_eq!(outcome["exit"], -2, "{outcome}");
    let changes = outcome["changes"].as_object().unwrap();
    assert_eq!(
        changes.keys().collect::<Vec<_>>(),
        ["project/.mir/capability-lock.json"]
    );
    let registration = &changes["project/.mir/capability-lock.json"]["json"]["registration"];
    assert_eq!(registration["status"], "active");
}
/// The place of the home without a name differs by system, so no record can hold it.
#[test]
fn status_of_the_usual_home() {
    let cache = if cfg!(target_os = "macos") {
        "Library/Caches"
    } else {
        ".cache"
    };
    let guard = format!("user/{cache}/mir/capabilities/.apply.lock");
    let folders = Path::new(&guard)
        .ancestors()
        .map(|path| path.to_str().unwrap());
    let folders = folders.take_while(|path| *path != "user");
    let edit: Map<_, _> = folders
        .map(|path| (path.into(), json!("dir 755")))
        .collect();
    let case = json!({"name": "", "remote": "A", "state": "clean", "argv": ["status", "--json"],
        "edit": edit, "env": {"MIR_CAPABILITY_HOME": null}});
    let outcome = Console::with_python(LOUD).run(&case);
    assert_eq!(outcome["stdout"]["json"]["reason"], "busy", "{outcome}");
}
#[test]
fn folders_of_a_cloud_service() {
    let folder = |parts: &[&str]| std::iter::once(&"/").chain(parts).collect::<PathBuf>();
    let shared = Some("macOS CloudStorage");
    for (parts, service) in [
        (["Users", "a", "Library", "CloudStorage", "x"], shared),
        (
            ["users", "a", "library", "Mobile Documents", "x"],
            Some("iCloud Drive"),
        ),
        (["Users", "a", "Library", "Caches", "CloudStorage"], None),
        (["Users", "Library", "CloudStorage", "x", "y"], None),
        (["srv", "a", "Library", "CloudStorage", "x"], None),
    ] {
        assert_eq!(reader::synchronised(&folder(&parts)), service, "{parts:?}");
    }
}

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}
fn fixture(name: &str) -> String {
    let path = repository().join("tests/fixtures/capability_port");
    fs::read_to_string(path.join(name)).unwrap()
}
fn target() -> String {
    let system = if cfg!(target_os = "macos") {
        "Darwin"
    } else {
        "Linux"
    };
    host_target(system, std::env::consts::ARCH).unwrap()
}
/// `json.dumps(value, indent=2, sort_keys=True)` and a newline.
fn dumped(value: &Value) -> String {
    python_json::Value::from(value).json_sorted(true) + "\n"
}

fn recorded(family: &str) -> Vec<Value> {
    serde_json::from_str(&fixture(&format!("cases/{family}.json"))).unwrap()
}
fn replay(family: &str) {
    compare(family, &recorded(family), &Console::new());
}
fn compare(family: &str, cases: &[Value], console: &Console) {
    let next = Mutex::new(cases.iter());
    let failures = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                loop {
                    let Some(case) = next.lock().unwrap().next() else {
                        return;
                    };
                    let name = format!("{family}/{}", case["name"].as_str().unwrap());
                    let mut expected = case.clone();
                    if let Some((_, exit, stderr)) = DIFFERS.iter().find(|row| row.0 == name) {
                        assert_ne!(
                            (&case["exit"], &case["stderr"]),
                            (&json!(exit), &json!(stderr))
                        );
                        expected["exit"] = json!(exit);
                        expected["stderr"] = json!(stderr);
                    }
                    let actual = console.run(case);
                    for key in ["exit", "stdout", "stderr", "calls", "changes"] {
                        if actual[key] != expected[key] {
                            failures.lock().unwrap().push(format!(
                                "{name}: {key}\n--- recorded\n{:#}\n--- now\n{:#}",
                                expected[key], actual[key]
                            ));
                        }
                    }
                }
            });
        }
    });
    let failures = failures.into_inner().unwrap();
    assert!(
        failures.is_empty(),
        "{} differences in {} cases\n{}",
        failures.len(),
        cases.len(),
        failures.join("\n")
    );
}

/// The provider: one bare repository that holds every recorded revision.
struct Remote {
    home: tempfile::TempDir,
    git: PathBuf,
    commits: BTreeMap<String, String>,
    /// Content to the names that it has in the revisions, as `<revision>:<path>`.
    sources: BTreeMap<String, Vec<String>>,
    /// The values that depend on the host or on the living hook table, and their tokens.
    tokens: Vec<(String, String)>,
    states: BTreeMap<String, Tree>,
}

fn remote() -> &'static Remote {
    static REMOTE: OnceLock<Remote> = OnceLock::new();
    REMOTE.get_or_init(Remote::build)
}

impl Remote {
    fn build() -> Self {
        let provider: Value = serde_json::from_str(&fixture("cases/provider.json")).unwrap();
        let home = tempfile::tempdir().unwrap();
        let path = Command::new("git").arg("--exec-path").output().unwrap();
        let git = Path::new(String::from_utf8(path.stdout).unwrap().trim()).join("git");
        let run = |cwd: &Path, args: &[&str]| {
            let mut command = Command::new(&git);
            command.args(args).current_dir(cwd).env_clear();
            command.env("PATH", "/usr/bin:/bin").env("HOME", cwd);
            command.env("GIT_CONFIG_NOSYSTEM", "1");
            command.env("GIT_CONFIG_GLOBAL", "/dev/null");
            for (name, value) in provider["identity"].as_object().unwrap() {
                command.env(name, value.as_str().unwrap());
            }
            let output = command.output().unwrap();
            assert!(output.status.success(), "git {args:?}: {output:?}");
            String::from_utf8(output.stdout).unwrap()
        };
        let bare = home.path().join("bare");
        run(
            home.path(),
            &["init", "-q", "--bare", bare.to_str().unwrap()],
        );
        let target = target();
        let base = provider["revisions"]["A"].as_object().unwrap();
        let (mut commits, mut sources) = (BTreeMap::new(), BTreeMap::<String, Vec<String>>::new());
        let mut hooks = String::new();
        for (name, changes) in provider["revisions"].as_object().unwrap() {
            let tree = home.path().join(name);
            let mut files = base.clone();
            files.extend(changes.as_object().unwrap().clone());
            for (path, entry) in &files {
                let (mode, text) = match entry {
                    Value::Null => continue,
                    Value::String(text) => ("100644", text.replace("<target>", &target)),
                    // The program accepts only the hook table of its own release.
                    _ if entry["from"].is_string() => {
                        let living = repository().join(entry["from"].as_str().unwrap());
                        ("100644", fs::read_to_string(living).unwrap())
                    }
                    _ => (
                        entry["mode"].as_str().unwrap(),
                        entry["text"].as_str().unwrap().to_owned(),
                    ),
                };
                let file = tree.join(path);
                fs::create_dir_all(file.parent().unwrap()).unwrap();
                if mode == "120000" {
                    symlink(text, file).unwrap();
                    continue;
                }
                fs::write(&file, &text).unwrap();
                let bits = if mode == "100755" { 0o755 } else { 0o644 };
                fs::set_permissions(&file, fs::Permissions::from_mode(bits)).unwrap();
                sources
                    .entry(text)
                    .or_default()
                    .push(format!("{name}:{path}"));
            }
            if name == "hooks" {
                hooks = tree_digest(&tree.join("plugins/mir-lifecycle-hooks"));
            }
            run(&tree, &["init", "-q"]);
            run(&tree, &["add", "--all"]);
            run(&tree, &["commit", "-q", "-m", name]);
            let commit = run(&tree, &["rev-parse", "HEAD"]).trim().to_owned();
            let recorded = &provider["commits"][name.as_str()];
            assert!(recorded.is_null() || *recorded == json!(commit), "{name}");
            let branch = format!("HEAD:refs/heads/{name}");
            run(&bare, &["fetch", "-q", tree.to_str().unwrap(), &branch]);
            commits.insert(name.clone(), commit);
        }
        let platform = if cfg!(target_os = "macos") {
            "macos"
        } else {
            "linux"
        };
        let tokens = [
            (commits["hooks"].clone(), "<commit:hooks>"),
            (commits["native"].clone(), "<commit:native>"),
            (hooks, "<digest:hooks>"),
            (target, "<target>"),
            (
                format!("\"platform\": \"{platform}\""),
                "\"platform\": \"<platform>\"",
            ),
        ]
        .map(|(value, token)| (value, token.to_owned()))
        .into();
        let described: Map<String, Value> =
            serde_json::from_str(&fixture("cases/states.json")).unwrap();
        let mut states = BTreeMap::new();
        while states.len() < described.len() {
            for (name, state) in &described {
                let tree = match state.get("state") {
                    None => object(&state["tree"]),
                    Some(from) => match states.get(from.as_str().unwrap()) {
                        Some(from) => applied(from, &state["changes"]),
                        None => continue,
                    },
                };
                states.insert(name.clone(), tree);
            }
        }
        Self {
            home,
            git,
            commits,
            sources,
            tokens,
            states,
        }
    }
    fn expand(&self, text: &str, root: &Path) -> String {
        let mut text = text.to_owned();
        for (value, token) in &self.tokens {
            text = text.replace(token, value);
        }
        text.replace("<root>", root.to_str().unwrap())
    }
}

fn object(value: &Value) -> Tree {
    value.as_object().unwrap().clone().into_iter().collect()
}
fn applied(tree: &Tree, changes: &Value) -> Tree {
    let mut tree = tree.clone();
    tree.extend(object(changes));
    tree.retain(|_, entry| !entry.is_null());
    tree
}
/// Every name below the folder, files with their bytes.
fn tree_digest(root: &Path) -> String {
    let mut input = Vec::new();
    for path in walk(root) {
        input.extend(path.strip_prefix(root).unwrap().to_str().unwrap().bytes());
        input.push(0);
        if path.is_file() {
            input.extend(fs::read(&path).unwrap());
        }
        input.push(0);
    }
    sha256(&input)
}
/// Every path below the folder in the order of its parts; links are not followed.
fn walk(root: &Path) -> Vec<PathBuf> {
    // The program leaves folders that nobody can read after a failed removal.
    let mut entries: Vec<_> = fs::read_dir(root)
        .into_iter()
        .flatten()
        .map(|entry| entry.unwrap().path())
        .collect();
    entries.sort();
    entries
        .into_iter()
        .flat_map(|path| {
            let below = if path.is_dir() && !path.is_symlink() {
                walk(&path)
            } else {
                Vec::new()
            };
            std::iter::once(path).chain(below)
        })
        .collect()
}
fn mode(path: &Path) -> String {
    format!("{:o}", fs::symlink_metadata(path).unwrap().mode() & 0o7777)
}

/// Replaces the root, random names, new times and bindings; equal values keep one token.
struct Cleaner {
    known: String,
    tokens: Vec<(String, String)>,
}
impl Cleaner {
    fn new(root: &Path, known: String) -> Self {
        let mut tokens = vec![(root.to_str().unwrap().to_owned(), "<root>".to_owned())];
        tokens.extend(remote().tokens.iter().cloned());
        Self { known, tokens }
    }
    fn learn(&mut self, kind: &str, values: impl IntoIterator<Item = String>) {
        for value in values {
            if self.known.contains(&value) || self.tokens.iter().any(|row| row.0 == value) {
                continue;
            }
            let prefix = format!("<{kind}:");
            let held = self.tokens.iter().filter(|row| row.1.starts_with(&prefix));
            let number = 1 + held.count();
            self.tokens.push((value, format!("{prefix}{number}>")));
        }
    }
    fn times(&mut self, text: &str) {
        static TIME: OnceLock<Regex> = OnceLock::new();
        let time = TIME.get_or_init(|| {
            Regex::new(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?\+00:00").unwrap()
        });
        self.learn("time", time.find_iter(text).map(|m| m.as_str().to_owned()));
    }
    fn clean(&self, text: &str) -> String {
        static RANDOM: OnceLock<[(Regex, &str); 4]> = OnceLock::new();
        let random = RANDOM.get_or_init(|| {
            [
                (
                    r"mir-capability-check-\w{8}",
                    "mir-capability-check-<random>",
                ),
                (r"/apply-\w{8}", "/apply-<random>"),
                (r"\.active\.stale-[0-9a-f]{16}", ".active.stale-<random>"),
                (r"\btmp[a-z0-9_]{8}\b", "tmp<random>"),
            ]
            .map(|(pattern, name)| (Regex::new(pattern).unwrap(), name))
        });
        let mut text = text.to_owned();
        for (pattern, name) in random {
            text = pattern.replace_all(&text, *name).into_owned();
        }
        for (value, token) in &self.tokens {
            text = text.replace(value, token);
        }
        text
    }
}

fn read(root: &Path, cleaner: &Cleaner) -> Tree {
    let mut tree = Tree::new();
    for path in walk(root) {
        let relative = path.strip_prefix(root).unwrap().to_str().unwrap();
        let first = relative.split('/').next().unwrap();
        if UNRECORDED.contains(&first) || relative == MARKER {
            continue;
        }
        let entry = if path.is_symlink() {
            let link = fs::read_link(&path).unwrap();
            json!(format!("link {}", cleaner.clean(link.to_str().unwrap())))
        } else if path.is_dir() {
            json!(format!("dir {}", mode(&path)))
        } else {
            match fs::read(&path) {
                Ok(bytes) => content(relative, &mode(&path), bytes, cleaner),
                Err(_) => json!({"mode": mode(&path), "text": null}),
            }
        };
        tree.insert(cleaner.clean(relative), entry);
    }
    tree
}
fn content(relative: &str, mode: &str, bytes: Vec<u8>, cleaner: &Cleaner) -> Value {
    let text = String::from_utf8(bytes).expect("a recorded file is text");
    if let Some(names) = remote().sources.get(&text) {
        let same = |name: &&String| relative.ends_with(name.split_once(':').unwrap().1);
        let name = names.iter().filter(same).min();
        let name = name.or(names.iter().min()).unwrap();
        return json!(format!("file {mode} {name}"));
    }
    let text = cleaner.clean(&text);
    match serde_json::from_str::<Value>(&text) {
        Ok(value) if dumped(&value) == text => json!({"mode": mode, "json": value}),
        _ => json!({"mode": mode, "text": text}),
    }
}
fn write(root: &Path, tree: &Tree) {
    let set_mode = |path: &Path, mode: &str| {
        let bits = u32::from_str_radix(mode, 8).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(bits)).unwrap();
    };
    let remote = remote();
    let mut folders = Vec::new();
    for (relative, entry) in tree {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let parts: Vec<_> = entry.as_str().unwrap_or("").splitn(3, ' ').collect();
        let (mode, text) = match parts[..] {
            ["link", ..] => {
                let link = &entry.as_str().unwrap()[5..];
                symlink(remote.expand(link, root), path).unwrap();
                continue;
            }
            ["dir", mode] => {
                fs::create_dir_all(&path).unwrap();
                folders.push((path, mode));
                continue;
            }
            ["file", mode, name] => (
                mode,
                // The content is the key that carries this name.
                remote
                    .sources
                    .iter()
                    .find(|(_, names)| names.iter().any(|held| held == name))
                    .unwrap()
                    .0
                    .clone(),
            ),
            _ => {
                let text = match entry.get("json") {
                    Some(value) => dumped(value),
                    None => entry["text"].as_str().unwrap().to_owned(),
                };
                (entry["mode"].as_str().unwrap(), remote.expand(&text, root))
            }
        };
        fs::write(&path, text).unwrap();
        set_mode(&path, mode);
    }
    for (path, mode) in folders.iter().rev() {
        set_mode(path, mode);
    }
}

/// The generation record of a guarded writer. It names the capability home by its inode. A case may
/// change it: `mode`, a second name (`linked`), and one text in place of another.
fn write_marker(cap: &Path, generation: &Value) {
    let phase = generation["phase"]
        .as_str()
        .or(generation.as_str())
        .unwrap();
    let identity = |path: &Path| match fs::metadata(path) {
        Ok(info) => json!({"device": info.dev(), "inode": info.ino()}),
        Err(_) => Value::Null,
    };
    let digest = |name: &str| fs::read(cap.join(name)).ok().map(|bytes| sha256(&bytes));
    let mut record = json!({"schema_version": 1, "home": identity(cap), "epoch": "a".repeat(32)});
    if phase.starts_with("stable") {
        record["phase"] = json!("stable");
        record["pins"] = json!({
            "active": identity(&cap.join("active")),
            "receipt_sha256": digest("active.json"),
            "registry_sha256": digest("consumers.json"),
            "ledger_sha256": digest("consumer-bindings.json"),
        });
        if phase == "stable-drift" {
            record["pins"]["receipt_sha256"] = json!("0".repeat(64));
        }
    } else {
        record["phase"] = json!(phase);
        record["prior_epoch"] = json!("b".repeat(32));
        record["guard"] = identity(cap);
        record["owner"] = json!({"pid": 1, "instance_id": "c".repeat(32)});
    }
    let marker = cap.join(MARKER.split_once('/').unwrap().1);
    let mut body = record.to_string();
    if let [old, new] = strings(&generation["replace"]).collect::<Vec<_>>()[..] {
        assert_eq!(body.matches(old).count(), 1, "{old}");
        body = body.replace(old, new);
    }
    fs::write(&marker, body).unwrap();
    if generation["linked"] == true {
        fs::hard_link(&marker, cap.with_file_name("bin").join("marker")).unwrap();
    }
    let mode = generation["mode"].as_str().unwrap_or("600");
    let mode = u32::from_str_radix(mode, 8).unwrap();
    fs::set_permissions(marker, fs::Permissions::from_mode(mode)).unwrap();
}

/// The one JSON document of standard output as data, with the form it was printed in.
fn printed(text: &str) -> Value {
    let Ok(value) = serde_json::from_str::<Value>(text) else {
        return json!(text);
    };
    let sorted = python_json::Value::from(&value);
    for (form, pretty) in [("compact", false), ("indented", true)] {
        if sorted.json_sorted(pretty) + "\n" == text {
            return json!({"form": form, "json": value});
        }
    }
    json!(text)
}

/// The console with the interpreter that it starts for the parts that are not native yet.
struct Console {
    folder: tempfile::TempDir,
}
impl Console {
    fn new() -> Self {
        let python = repository().join(".venv/bin/python");
        assert!(
            python.exists(),
            "the recorded cases need the interpreter of this checkout: run `uv sync` ({})",
            python.display()
        );
        Self::with_python(&format!("exec '{}' \"$@\"\n", python.display()))
    }
    /// The Python program in place of the console.
    fn python() -> Self {
        let python = repository().join(".venv/bin/python");
        Self::with_program(&format!("exec '{}' -m mir.cli \"$@\"\n", python.display()))
    }
    fn with_program(script: &str) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let program = folder.path().join("mir");
        executable::write(&program, format!("#!/bin/sh\n{script}")).unwrap();
        fs::set_permissions(program, fs::Permissions::from_mode(0o755)).unwrap();
        Self { folder }
    }
    fn with_python(script: &str) -> Self {
        let folder = tempfile::tempdir().unwrap();
        shared_program::link(env!("CARGO_BIN_EXE_mir"), folder.path().join("mir"));
        let python = folder.path().join("python");
        executable::write(&python, format!("#!/bin/sh\n{script}")).unwrap();
        fs::set_permissions(python, fs::Permissions::from_mode(0o755)).unwrap();
        Self { folder }
    }

    fn run(&self, case: &Value) -> Value {
        let remote = remote();
        let temp = tempfile::tempdir().unwrap();
        let root = &temp.path().canonicalize().unwrap();
        let text = |key: &str| case[key].as_str();
        let state = applied(&remote.states[text("state").unwrap()], &case["edit"]);
        write(root, &state);
        fs::create_dir(root.join("bin")).unwrap();
        for name in ["git", "claude", "codex"] {
            if strings(&case["without"]).any(|missing| missing == name) {
                continue;
            }
            let script = fixture(if name == "git" {
                "git.sh"
            } else {
                "runtime.sh"
            });
            let program = root.join("bin").join(name);
            executable::write(&program, script).unwrap();
            fs::set_permissions(program, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let copy = Command::new("/bin/cp")
            .arg("-R")
            .args([remote.home.path().join("bare"), root.join("source.git")])
            .status();
        assert!(copy.unwrap().success());
        let main = &remote.commits[text("remote").unwrap()];
        fs::write(root.join("source.git/refs/heads/main"), format!("{main}\n")).unwrap();
        fs::write(root.join("calls.log"), "").unwrap();
        let faults: String = strings(&case["faults"]).map(|f| format!("{f}\n")).collect();
        if !faults.is_empty() {
            fs::write(root.join("faults"), faults).unwrap();
        }
        let marker = case.get("generation").map(|generation| {
            write_marker(&root.join("cap"), generation);
            fs::read(root.join(MARKER)).unwrap()
        });
        let start = read(root, &Cleaner::new(root, String::new()));
        assert_eq!(start, state, "the start tree of {}", case["name"]);

        let cwd = root.join(text("cwd").unwrap_or("project"));
        // The record was made with this umask; the program follows the signal of its child.
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "umask 022; exec \"$0\" capability \"$@\""]);
        command.arg(self.folder.path().join("mir"));
        command.args(strings(&case["argv"]).map(|word| remote.expand(word, root)));
        command.current_dir(&cwd).env_clear();
        for (name, value) in environment(root, &case["env"]) {
            command.env(name, value);
        }
        let output = command.output().unwrap();
        let (out, err) = (
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        );
        if let Some(marker) = marker {
            assert_eq!(fs::read(root.join(MARKER)).unwrap(), marker);
        }
        let mut cleaner = Cleaner::new(root, json!(start).to_string());
        cleaner.times(&out);
        for document in [
            cwd.join(".mir/capability-lock.json"),
            root.join("cap/active.json"),
        ] {
            cleaner.times(&fs::read_to_string(document).unwrap_or_default());
        }
        let ledger = fs::read_to_string(root.join("cap/consumer-bindings.json"));
        if let Ok(ledger) = python_json::parse(&ledger.unwrap_or_default()) {
            let rows = ledger["consumers"]
                .as_object()
                .into_iter()
                .flat_map(|o| o.iter());
            let bindings = rows.filter_map(|row| row.1.as_str().map(str::to_owned));
            cleaner.learn("binding", bindings.filter(|binding| binding.len() == 64));
        }
        let log = fs::read_to_string(root.join("calls.log")).unwrap();
        let mut calls: Vec<Vec<String>> = log
            .lines()
            .map(|line| cleaner.clean(line).split('\t').map(str::to_owned).collect())
            .collect();
        if case["polls"] == true {
            let mut seen = BTreeSet::new();
            calls.retain(|call| seen.insert(call.clone()));
        }
        let after = read(root, &cleaner);
        let mut changes = Map::new();
        for path in start.keys().chain(after.keys()) {
            let partly = text("partly").is_some_and(|p| path.starts_with(&format!("{p}/")));
            if start.get(path) != after.get(path) && !partly {
                let entry = after.get(path).cloned().unwrap_or_default();
                changes.insert(path.clone(), entry);
            }
        }
        for path in walk(root) {
            if path.is_dir() && !path.is_symlink() {
                fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        json!({
            "exit": output.status.code().unwrap_or_else(|| -output.status.signal().unwrap()),
            "stdout": printed(&cleaner.clean(&out)),
            "stderr": cleaner.clean(&err),
            "calls": calls,
            "changes": changes,
        })
    }
}

fn strings(value: &Value) -> impl Iterator<Item = &str> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .map(|item| item.as_str().unwrap())
}

/// Nothing of the caller's environment passes on, and no address reaches the network.
fn environment(root: &Path, extra: &Value) -> BTreeMap<String, String> {
    let below = |name: &str| root.join(name).to_str().unwrap().to_owned();
    let proxy = "http://127.0.0.1:9".to_owned();
    let mut environment: BTreeMap<String, String> = [
        ("HOME", below("user")),
        ("CODEX_HOME", below("codex")),
        ("CLAUDE_CONFIG_DIR", below("user/.claude")),
        ("MIR_CAPABILITY_HOME", below("cap")),
        // The program finds the account record without HOME, so a case always names its own.
        ("MIR_LOCAL_SOURCE", below("local-source.json")),
        ("TMPDIR", below("tmp")),
        ("PATH", format!("{}:/usr/bin:/bin", below("bin"))),
        ("LANG", "C.UTF-8".into()),
        ("HTTPS_PROXY", proxy.clone()),
        ("HTTP_PROXY", proxy),
        (
            "PYTHONPATH",
            repository().join("src").to_str().unwrap().into(),
        ),
        ("PYTHONDONTWRITEBYTECODE", "1".into()),
        ("MIR_CASE_ROOT", root.to_str().unwrap().into()),
        ("MIR_CASE_GIT", remote().git.to_str().unwrap().into()),
    ]
    .map(|(name, value)| (name.to_owned(), value))
    .into();
    for (name, value) in extra.as_object().into_iter().flatten() {
        match value.as_str() {
            Some(text) => environment.insert(name.clone(), remote().expand(text, root)),
            None => environment.remove(name),
        };
    }
    environment
}

/// `finalize` in this process, with a host that gets an interrupt with the first file in place.
mod stop {
    use handoff_packet::mir_cli::bootstrap::{
        CommandOutput, CommandRequest, Error, Host, ProductionHost,
    };
    use handoff_packet::mir_core::capabilities::{attest, reader::Request};
    use std::path::{Path, PathBuf};

    pub fn between_the_files() {
        let request = Request {
            project: std::env::current_dir().unwrap().canonicalize().unwrap(),
            ..Request::default()
        };
        let mut host = Stopped(ProductionHost::default());
        let result = attest::finalize(&request, true, true, &mut host);
        panic!("the interrupt did not end the program: {result:?}");
    }
    struct Stopped(ProductionHost);
    impl Host for Stopped {
        fn replace(&mut self, source: &Path, destination: &Path) -> Result<(), Error> {
            self.0.replace(source, destination)?;
            let pid = std::process::id().to_string();
            let mut kill = std::process::Command::new("/bin/kill");
            assert!(kill.args(["-INT", &pid]).status().unwrap().success());
            Ok(())
        }
        fn env(&mut self, name: &str) -> Option<String> {
            self.0.env(name)
        }
        fn which(&mut self, name: &str) -> Option<PathBuf> {
            self.0.which(name)
        }
        fn resolve(&mut self, path: &Path) -> Result<PathBuf, Error> {
            self.0.resolve(path)
        }
        fn expanduser(&mut self, path: &Path) -> Result<PathBuf, Error> {
            self.0.expanduser(path)
        }
        fn is_dir(&mut self, path: &Path) -> bool {
            self.0.is_dir(path)
        }
        fn writable(&mut self, path: &Path) -> bool {
            self.0.writable(path)
        }
        fn device(&mut self, path: &Path) -> Result<u64, Error> {
            self.0.device(path)
        }
        fn run(&mut self, request: &CommandRequest) -> Result<CommandOutput, Error> {
            self.0.run(request)
        }
        fn platform_system(&mut self) -> String {
            self.0.platform_system()
        }
    }
}
