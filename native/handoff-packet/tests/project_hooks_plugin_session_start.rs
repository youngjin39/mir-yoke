//! `project-hooks plugin session-start` as a process. A client runs the program from the plugin
//! cache in its home, so a case for one client installs the program there; the program that Cargo
//! built lies in no cache and serves a client that nobody knows. What the index block holds is
//! covered in process by the `session_start_memory` tests. Every child resolves the account
//! console from a scratch capability home, never from the account, and gets a fixture account
//! whose settings file no release wrote, so it stays as it is.
#![cfg(unix)]
#[path = "support/account_home.rs"]
mod account_home;
#[path = "support/shared_program.rs"]
mod shared_program;
use account_home::AccountHome;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, SystemTime};

const ALL: &str = r#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":[]}"#;
const COMMIT: &str = "abcdef0123456789abcdef0123456789abcdef01";
const PACKAGE: &str = "0000000000000000000000000000000000000000000000000000000000000001";
const NOT_CONVERTED: &str = "[mir] central receipt not refreshed: not-converted\n";

struct Tree {
    _dir: tempfile::TempDir,
    root: PathBuf,
    account: AccountHome,
    program: PathBuf,
}

impl Tree {
    fn project(&self) -> PathBuf {
        self.root.join("project")
    }

    fn home(&self) -> PathBuf {
        self.root.join("home")
    }

    fn capabilities(&self) -> PathBuf {
        self.root.join("capabilities")
    }

    fn receipt_path(&self) -> PathBuf {
        self.project().join(".mir/bootstrap-receipt.json")
    }

    fn receipt(&self) -> Value {
        serde_json::from_slice(&fs::read(self.receipt_path()).unwrap()).unwrap()
    }

    /// A tree whose project plans `converted`: the declaration and an ignore of `.mir/`.
    fn converted(declaration: &str) -> Self {
        let tree = Self::new(Some(declaration));
        fs::write(tree.project().join(".gitignore"), ".mir/\n").unwrap();
        tree
    }

    /// A scratch tree whose HOME holds an index for the project, so any
    /// mistaken lookup that reaches HOME would print it.
    fn new(declaration: Option<&str>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let account = AccountHome::new();
        account.set(Some("{}"));
        let tree = Self {
            _dir: dir,
            root,
            account,
            program: env!("CARGO_BIN_EXE_project-hooks").into(),
        };
        fs::create_dir_all(tree.project()).unwrap();
        fs::create_dir_all(tree.root.join("stubs")).unwrap();
        fs::create_dir_all(tree.root.join("tmp")).unwrap();
        for name in ["codex", "claude"] {
            let path = tree.root.join("stubs").join(name);
            let marker = tree.root.join(format!("{name}.ran"));
            fs::write(
                &path,
                format!("#!/bin/sh\n: > '{}'\nexit 97\n", marker.display()),
            )
            .unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        // A scratch capability home with a release record and a console stub that must never run.
        let bin = tree
            .capabilities()
            .join("active/plugins/mir-lifecycle-hooks/bin");
        fs::create_dir_all(&bin).unwrap();
        fs::write(
            bin.join("mir"),
            format!(
                "#!/bin/sh\n: > '{}'\nexit 97\n",
                tree.root.join("mir.ran").display()
            ),
        )
        .unwrap();
        fs::set_permissions(bin.join("mir"), fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(
            tree.capabilities().join("active.json"),
            json!({"commit": COMMIT, "materialized_plugins": {"mir-lifecycle-hooks": PACKAGE}})
                .to_string(),
        )
        .unwrap();
        let slug: String = tree
            .project()
            .to_str()
            .unwrap()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        let memory = tree
            .home()
            .join(".claude/projects")
            .join(slug)
            .join("memory");
        fs::create_dir_all(&memory).unwrap();
        fs::write(memory.join("MEMORY.md"), "- synthetic note\n").unwrap();
        if let Some(declaration) = declaration {
            fs::create_dir_all(tree.project().join("harness")).unwrap();
            fs::write(
                tree.project().join("harness/project-hooks.json"),
                declaration,
            )
            .unwrap();
        }
        tree
    }

    /// From here on the case runs the program that lies in the plugin cache of this home.
    fn install(&mut self, home: &Path) {
        let bin = home.join("plugins/cache/mir-yoke/mir-lifecycle-hooks/1.0.0/bin");
        fs::create_dir_all(&bin).unwrap();
        for program in [
            env!("CARGO_BIN_EXE_guard-launcher"),
            env!("CARGO_BIN_EXE_project-hooks"),
        ] {
            self.program = bin.join(Path::new(program).file_name().unwrap());
            shared_program::link(program, &self.program);
        }
    }

    /// The same tree for a Codex session.
    fn codex(mut self) -> Self {
        let home = self.account.path().join(".codex");
        self.install(&home);
        self
    }

    fn run(&self, args: &[&str], env: &[(&str, &str)]) -> Output {
        self.run_binary(&self.program, args, env)
    }

    fn run_binary(&self, binary: &Path, args: &[&str], env: &[(&str, &str)]) -> Output {
        let mut command = Command::new(binary);
        command
            .args(args)
            .env_clear()
            .env("PATH", self.root.join("stubs"))
            .env("HOME", self.home())
            .env("TMPDIR", self.root.join("tmp"))
            .env("LC_ALL", "C")
            .env("CLAUDE_PROJECT_DIR", self.project())
            .env("MIR_CAPABILITY_HOME", self.capabilities())
            .current_dir(self.project());
        for (key, value) in env {
            command.env(key, value);
        }
        self.account.apply(&mut command).output().unwrap()
    }

    fn snapshot(&self) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
        fn visit(path: &Path, out: &mut BTreeMap<PathBuf, Option<Vec<u8>>>) {
            for entry in fs::read_dir(path).unwrap() {
                let path = entry.unwrap().path();
                let meta = fs::symlink_metadata(&path).unwrap();
                if meta.is_dir() {
                    out.insert(path.clone(), None);
                    visit(&path, out);
                } else {
                    out.insert(path.clone(), Some(fs::read(&path).unwrap()));
                }
            }
        }
        let mut out = BTreeMap::new();
        visit(&self.root, &mut out);
        out
    }

    fn assert_silent(&self, env: &[(&str, &str)], case: &str) {
        self.assert_quiet(env, case, "");
    }

    /// Exit 0, no stdout, exactly `stderr`, an unchanged tree and no program run.
    fn assert_quiet(&self, env: &[(&str, &str)], case: &str, stderr: &str) {
        let before = self.snapshot();
        let output = self.session_start(env, case);
        assert!(
            output.stdout.is_empty(),
            "{case} stdout {:?}",
            output.stdout
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stderr),
            stderr,
            "{case} stderr"
        );
        assert_eq!(self.snapshot(), before, "{case} tree");
    }

    /// One plugin session start: exit 0 and no stand-in program run.
    fn session_start(&self, env: &[(&str, &str)], case: &str) -> Output {
        let output = self.run(&["plugin", "session-start"], env);
        assert_eq!(output.status.code(), Some(0), "{case} exit");
        for name in ["codex", "claude", "mir"] {
            assert!(
                !self.root.join(format!("{name}.ran")).exists(),
                "{case} {name}"
            );
        }
        output
    }

    /// A session start that issued or kept the receipt: exit 0, no stdout, no stderr.
    fn session_start_clean(&self, env: &[(&str, &str)], case: &str) {
        let output = self.session_start(env, case);
        assert!(
            output.stdout.is_empty(),
            "{case} stdout {:?}",
            output.stdout
        );
        assert!(
            output.stderr.is_empty(),
            "{case} stderr {:?}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn undeclared_project_silent_exit0() {
    Tree::new(None).codex().assert_silent(&[], "undeclared");
}

#[test]
fn invalid_declaration_silent_exit0() {
    for declaration in [
        r#"{"schema_version":3,"delivery":"plugin","jobs":"all","except":[]}"#,
        r#"{"schema_version":4,"delivery":"plugin","jobs":"other","except":[]}"#,
        "{",
    ] {
        let tree = Tree::new(Some(declaration)).codex();
        tree.assert_silent(&[], declaration);
    }
}

#[test]
fn excepted_job_silent() {
    for declaration in [
        r#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":["session-start"]}"#,
        r#"{"schema_version":4,"delivery":"plugin","jobs":["pre-compact"],"except":[]}"#,
    ] {
        let tree = Tree::new(Some(declaration)).codex();
        tree.assert_silent(&[], declaration);
    }
}

// The process inherits its variables, so none of them says which client runs it.
#[test]
fn a_variable_does_not_make_a_codex_session() {
    let tree = Tree::new(Some(ALL));
    for env in [
        &[][..],
        &[("CODEX_THREAD_ID", "thread-1")],
        &[("CODEX_THREAD_ID", "")],
        &[("MIR_RUNTIME", "codex")],
        &[("MIR_RUNTIME", "claude")],
        &[("CLAUDE_SESSION_ID", "session-1")],
    ] {
        // The fixture is not converted, so the receipt refresh adds its one line.
        tree.assert_quiet(env, &format!("{env:?}"), NOT_CONVERTED);
    }
}

#[test]
fn direct_subcommand_unchanged_under_codex_markers() {
    let tree = Tree::new(Some(ALL));
    let before = tree.snapshot();
    let plain = tree.run(&["session-start"], &[]);
    assert_eq!(plain.status.code(), Some(0));
    assert!(plain.stdout.starts_with(b"=== SESSION CONTEXT ===\n"));
    assert!(!String::from_utf8_lossy(&plain.stdout).contains("synthetic note"));
    for env in [
        &[("CODEX_THREAD_ID", "thread-1")][..],
        &[("MIR_RUNTIME", "codex")],
        &[("CODEX_THREAD_ID", "thread-1"), ("MIR_RUNTIME", "codex")],
    ] {
        let marked = tree.run(&["session-start"], env);
        assert_eq!(marked.status, plain.status, "{env:?}");
        assert_eq!(marked.stdout, plain.stdout, "{env:?}");
        assert_eq!(marked.stderr, plain.stderr, "{env:?}");
    }
    assert_eq!(tree.snapshot(), before);
}

#[test]
fn first_session_of_an_opted_in_project_writes_the_global_settings() {
    // Neither an undeclared project nor one that excepts the job is a reason to write.
    for declaration in [
        None,
        Some(r#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":["session-start"]}"#),
    ] {
        let tree = Tree::new(declaration);
        tree.account.set(None);
        tree.assert_silent(&[], "not opted in");
        assert!(!tree.account.file().exists());
    }

    // The settings do not depend on the guard, and neither job stops the other.
    for declaration in [ALL.to_owned(), ALL.replace("[]", r#"["pre-tool-use"]"#)] {
        let tree = Tree::converted(&declaration);
        fs::remove_dir_all(tree.account.path().join(".mir")).unwrap();
        let home = tree.home().join(".mir");
        let output = tree.session_start(&[], "first");
        let version = include_str!("../../../VERSION").trim();
        let file = tree.account.file();
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            format!(
                "[mir] global settings: release {version} wrote its defaults to {}\n",
                file.display()
            )
        );
        assert!(output.stderr.is_empty(), "{output:?}");
        assert_eq!(tree.receipt_path().exists(), declaration == ALL);
        assert!(!home.exists(), "HOME is not the account's home");
        let written: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        assert_eq!(written["release"]["version"], version);
        assert_eq!(fs::metadata(&file).unwrap().mode() & 0o777, 0o644);
        tree.session_start_clean(&[], "second");

        // A write that fails is one line and never the status of the session.
        let folder = file.parent().unwrap();
        fs::remove_file(&file).unwrap();
        fs::set_permissions(folder, fs::Permissions::from_mode(0o555)).unwrap();
        let refused = fs::write(folder.join("probe"), "").is_err();
        let output = tree.session_start(&[], "read-only folder");
        fs::set_permissions(folder, fs::Permissions::from_mode(0o755)).unwrap();
        if refused {
            let stdout = String::from_utf8_lossy(&output.stdout);
            let start = format!("[mir] global settings: cannot write {}: ", file.display());
            assert!(stdout.starts_with(&start), "{stdout}");
            assert_eq!(stdout.lines().count(), 1, "{stdout}");
        }
    }
}

#[test]
fn session_start_refreshes_after_declaration_edit() {
    let tree = Tree::converted(ALL);
    tree.session_start_clean(&[], "first");
    let before = tree.receipt();
    assert_eq!(before["mode"], "central_form");
    assert_eq!(before["status"], "ready");
    assert_eq!(before["project_root"], tree.project().to_str().unwrap());
    assert_eq!(before["declaration"]["path"], "harness/project-hooks.json");
    assert_eq!(before["plugin"]["commit"], COMMIT);
    // Same meaning, different bytes: still converted and still serving both jobs.
    fs::write(
        tree.project().join("harness/project-hooks.json"),
        format!("{ALL}\n"),
    )
    .unwrap();
    tree.session_start_clean(&[], "after edit");
    let after = tree.receipt();
    assert_ne!(
        after["declaration"]["sha256"],
        before["declaration"]["sha256"]
    );
    let mut rest = after.clone();
    rest["declaration"] = before["declaration"].clone();
    assert_eq!(rest, before, "only the declaration fact changes");
}

#[test]
fn session_start_records_runtime() {
    // A converted project whose root has a non-ASCII character has no memory slug, so
    // the Codex run prints no index block either.
    let mut tree = Tree::new(None);
    let project = tree.root.join("proj\u{e9}ct");
    fs::create_dir_all(project.join("harness")).unwrap();
    fs::write(project.join("harness/project-hooks.json"), ALL).unwrap();
    fs::write(project.join(".gitignore"), ".mir/\n").unwrap();
    let dir = project.to_str().unwrap();
    let observed = || {
        let bytes = fs::read(project.join(".mir/bootstrap-receipt.json")).unwrap();
        serde_json::from_slice::<Value>(&bytes).unwrap()["observed"].clone()
    };
    let env = [("CLAUDE_PROJECT_DIR", dir)];
    tree.session_start_clean(&env, "unknown client");
    assert_eq!(observed(), json!({}));
    let account = tree.account.path().to_owned();
    tree.install(&account.join(".claude"));
    tree.session_start_clean(&env, "claude");
    assert_eq!(observed(), json!({"claude": COMMIT}));
    tree.install(&account.join(".codex"));
    tree.session_start_clean(&env, "codex");
    assert_eq!(observed(), json!({"claude": COMMIT, "codex": COMMIT}));
}

#[test]
fn session_start_unchanged_keeps_mtime() {
    let tree = Tree::converted(ALL);
    tree.session_start_clean(&[], "first");
    let path = tree.receipt_path();
    let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(old)
        .unwrap();
    let inode = fs::metadata(&path).unwrap().ino();
    let before = tree.snapshot();
    tree.session_start_clean(&[], "second");
    let metadata = fs::metadata(&path).unwrap();
    assert_eq!(metadata.modified().unwrap(), old);
    assert_eq!(metadata.ino(), inode);
    assert_eq!(tree.snapshot(), before);
}

#[test]
fn session_start_not_converted_one_line() {
    // No ignore of `.mir/`: the plan still has a write, so nothing is issued.
    let tree = Tree::new(Some(ALL));
    tree.assert_quiet(&[], "never converted", NOT_CONVERTED);
    assert!(!tree.project().join(".mir").exists());
    // A project that leaves `converted` keeps its receipt and gets the same one line.
    fs::write(tree.project().join(".gitignore"), ".mir/\n").unwrap();
    tree.session_start_clean(&[], "converted");
    assert!(tree.receipt_path().is_file());
    fs::remove_file(tree.project().join(".gitignore")).unwrap();
    tree.assert_quiet(&[], "drifted", NOT_CONVERTED);
}

#[test]
fn session_start_excepted_writes_nothing() {
    for declaration in [
        r#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":["session-start"]}"#,
        r#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":["pre-tool-use"]}"#,
    ] {
        let tree = Tree::converted(declaration);
        tree.assert_silent(&[], declaration);
        assert!(!tree.project().join(".mir").exists(), "{declaration}");
    }
}

#[test]
fn session_start_keeps_orphaned_adoption_receipt() {
    let tree = Tree::converted(ALL);
    fs::create_dir(tree.project().join(".mir")).unwrap();
    fs::write(
        tree.receipt_path(),
        json!({"mode": "existing_repository_adoption", "source": {"mir_yoke_commit": COMMIT}})
            .to_string(),
    )
    .unwrap();
    tree.assert_quiet(
        &[],
        "orphan",
        "[mir] central receipt not refreshed: foreign-receipt\n",
    );
}

/// Each client keeps the plugin in the cache of its own home and starts the program there. That
/// place names the client: a hook gets no variable that does, and it inherits the ones of a session
/// that started this one.
#[test]
fn the_place_of_the_program_names_the_client() {
    let mut cases = Vec::new();
    let mut add = |name, home: &'static str, env: &[(&'static str, &'static str)], expected| {
        cases.push((name, home, env.to_vec(), expected));
    };
    add("Codex, no variable at all", "account/.codex", &[], "codex");
    add("Claude, no variable", "account/.claude", &[], "claude");
    let own = [("CODEX_HOME", "own-codex")];
    add("Codex with a home of its own", "own-codex", &own, "codex");
    let own = [("CLAUDE_CONFIG_DIR", "own-claude")];
    add("Claude with its own folder", "own-claude", &own, "claude");
    let profile = [("CLAUDE_CONFIG_DIR", "profile")];
    add(
        "Claude, linked plugins",
        "account/.claude",
        &profile,
        "claude",
    );
    let inherited = [("CODEX_THREAD_ID", "thread-1"), ("MIR_RUNTIME", "codex")];
    let from_codex = "Claude, started from a Codex shell";
    add(from_codex, "account/.claude", &inherited, "claude");
    let inherited = [("CLAUDE_CONFIG_DIR", "profile"), ("MIR_RUNTIME", "claude")];
    let from_claude = "Codex, started from a Claude session";
    add(from_claude, "account/.codex", &inherited, "codex");
    add("a program in no client's cache", "elsewhere", &[], "");
    let thread = [("CODEX_THREAD_ID", "thread-1")];
    add("elsewhere below a Codex shell", "elsewhere", &thread, "");
    for (name, home, env, expected) in cases {
        let mut tree = Tree::converted(ALL);
        let (account, root) = (tree.account.path().to_owned(), tree.root.clone());
        let place = |path: &str| match path.strip_prefix("account/") {
            Some(path) => account.join(path),
            None => root.join(path),
        };
        for home in [
            "account/.claude",
            "account/.codex",
            "own-codex",
            "own-claude",
        ] {
            fs::create_dir_all(place(home).join("plugins")).unwrap();
        }
        fs::create_dir(place("profile")).unwrap();
        let plugins = place("account/.claude").join("plugins");
        std::os::unix::fs::symlink(plugins, place("profile").join("plugins")).unwrap();
        let home = place(home);
        tree.install(&home);
        let env: Vec<_> = env
            .into_iter()
            .map(|(key, value)| match key {
                "CODEX_HOME" | "CLAUDE_CONFIG_DIR" => (key, place(value).display().to_string()),
                _ => (key, value.to_owned()),
            })
            .collect();
        let env: Vec<_> = env.iter().map(|(key, v)| (*key, v.as_str())).collect();
        let output = tree.session_start(&env, name);
        assert!(output.stderr.is_empty(), "{name} {output:?}");
        // Claude Code gives its sessions the index itself.
        let block = "## Project memory index (read-only copy)\n- synthetic note\n";
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            if expected == "codex" { block } else { "" },
            "{name}"
        );
        let observed = match expected {
            "" => json!({}),
            client => json!({ client: COMMIT }),
        };
        assert_eq!(tree.receipt()["observed"], observed, "{name}");
    }
}

#[test]
fn guard_notice_only_in_serving_plugin_cache() {
    let tree = Tree::new(None);
    let project = tree.root.join("projéct");
    fs::create_dir_all(project.join("harness")).unwrap();
    let declaration = project.join("harness/project-hooks.json");
    let built = Path::new(env!("CARGO_BIN_EXE_project-hooks"));
    let claude = tree.root.join("claude");
    let codex = tree.root.join("codex");
    let mut outputs = Vec::new();
    for home in [&claude, &codex] {
        let bin = home.join("plugins/cache/mir-yoke/mir-lifecycle-hooks/1.0.0/bin");
        fs::create_dir_all(&bin).unwrap();
        let cached = bin.join("project-hooks");
        shared_program::link(built, &cached);
        let env = [
            ("CLAUDE_PROJECT_DIR", project.to_str().unwrap()),
            ("CLAUDE_CONFIG_DIR", claude.to_str().unwrap()),
            ("CODEX_HOME", codex.to_str().unwrap()),
        ];
        let run = |path: &Path, stderr: &str| {
            let out = tree.run_binary(path, &["plugin", "session-start"], &env);
            assert!(out.status.success());
            assert_eq!(out.stderr, stderr.as_bytes());
            out.stdout
        };
        fs::write(&declaration, ALL).unwrap();
        assert!(run(built, NOT_CONVERTED).is_empty());
        outputs.push(run(&cached, NOT_CONVERTED));
        fs::write(&declaration, ALL.replace("[]", r#"["pre-tool-use"]"#)).unwrap();
        assert!(run(&cached, "").is_empty());
    }
    for (cli, output) in ["claude", "codex"].into_iter().zip(outputs) {
        assert_eq!(output, format!("[mir] central guard not working for {cli}: guard-launcher is missing or not executable in the mir-lifecycle-hooks plugin; tool calls run without the central guard. Remedy: reinstall the pinned mir-lifecycle-hooks release.\n").as_bytes());
    }
}
