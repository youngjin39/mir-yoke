//! `mir check docs` as a person or a gate sees it: invented projects in
//! `fixtures/check_docs.json`, and the two documents that the memory store writes.
#![cfg(unix)]
#![forbid(unsafe_code)]

use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

struct Project {
    _dir: tempfile::TempDir,
    home: PathBuf,
    root: PathBuf,
}

fn run(program: &str, home: &Path, cwd: &Path, argv: &[&str]) -> Output {
    Command::new(program)
        .env_clear()
        .env("HOME", home)
        .env("TMPDIR", home)
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CEILING_DIRECTORIES", home)
        .current_dir(cwd)
        .args(argv)
        .output()
        .unwrap()
}

impl Project {
    /// The clean project of the case file with `files` laid over it.
    fn new(fixture: &Value, files: &Value, git: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        let root = home.join("project");
        fs::create_dir(&root).unwrap();
        let project = Self {
            _dir: dir,
            home,
            root,
        };
        project.write(&fixture["project"]);
        project.write(files);
        if git {
            let made = project.git(&["init", "-q", "--template="]);
            assert!(made.status.success(), "{made:?}");
        }
        project
    }

    fn write(&self, files: &Value) {
        for (path, text) in files.as_object().unwrap() {
            let path = self.root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            match text.as_str() {
                Some(text) => fs::write(path, text).unwrap(),
                None => fs::remove_file(path).unwrap(),
            }
        }
    }

    fn git(&self, argv: &[&str]) -> Output {
        run("/usr/bin/git", &self.home, &self.root, argv)
    }

    fn mir(&self, cwd: &str, argv: &[&str]) -> Value {
        let cwd = self.root.join(cwd);
        let out = run(env!("CARGO_BIN_EXE_mir"), &self.home, &cwd, argv);
        let text = |bytes| String::from_utf8(bytes).unwrap();
        json!([out.status.code(), text(out.stdout), text(out.stderr)])
    }
}

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/check_docs.json")).unwrap()
}

#[test]
fn every_case_gives_the_answer_that_was_written_for_it() {
    let fixture = fixture();
    let cases = fixture["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 40);
    let mut failures = Vec::new();
    for case in cases {
        let project = Project::new(&fixture, &case["files"], case["git"] != false);
        for (name, target) in case["links"].as_object().into_iter().flatten() {
            let target = target.as_str().unwrap();
            std::os::unix::fs::symlink(target, project.root.join(name)).unwrap();
        }
        let argv = case["argv"].as_array().unwrap().iter();
        let argv: Vec<_> = std::iter::once("check")
            .chain(argv.map(|arg| arg.as_str().unwrap()))
            .collect();
        let mut got = project.mir(case["cwd"].as_str().unwrap_or(""), &argv);
        // The parser's own words are not part of the promise.
        if let Some((said, _)) = case["want"][2].as_str().unwrap().split_once("@TOML@") {
            let real = got[2].as_str().unwrap();
            assert!(real.len() > said.len() + 1, "{real}");
            if real.starts_with(said) {
                got[2] = format!("{said}@TOML@\n").into();
            }
        }
        if got != case["want"] {
            let text = |v: &Value| format!("{}\n{}{}", v[0], v[1].as_str().unwrap(), v[2]);
            let (got, want) = (text(&got), text(&case["want"]));
            failures.push(format!("== {}\n got {got}\nwant {want}", case["id"]));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn the_help_names_the_rules_and_the_exit_codes() {
    let project = Project::new(&fixture(), &json!({}), false);
    let parent = project.mir("", &["check", "--help"]);
    assert_eq!(parent[0], 0);
    let text = parent[1].as_str().unwrap();
    assert!(
        text.starts_with("usage: mir check [-h] {docs} ...\n"),
        "{text}"
    );
    let help = project.mir("", &["check", "docs", "--help"]);
    assert_eq!(help[0], 0);
    for part in ["--json", "exit codes: 0", "index", "Git ignores"] {
        assert!(help[1].as_str().unwrap().contains(part), "{part}");
    }
}

/// Name, size and time of every file in `.mir`.
fn store(root: &Path) -> Vec<(String, u64, std::time::SystemTime)> {
    let files = fs::read_dir(root.join(".mir")).unwrap().map(|entry| {
        let entry = entry.unwrap();
        let state = entry.metadata().unwrap();
        let name = entry.file_name().into_string().unwrap();
        (name, state.len(), state.modified().unwrap())
    });
    let mut files: Vec<_> = files.collect();
    files.sort();
    files
}

#[test]
fn an_old_generated_file_is_a_warning_and_the_store_stays_as_it_is() {
    let files = json!({
        "docs/memory-map.md": "# Map\n",
        "tasks/lessons.md": "# Lessons\n",
        "docs/notes/cedar.md": "---\ntitle: Cedar\nkeywords: [cedar]\n---\n# Cedar\n",
        "docs/old/pine.md": "---\ntitle: Pine\nkeywords: [pine]\n---\n# Pine\n"
    });
    let project = Project::new(&fixture(), &files, true);
    let ok = |argv: &[&str]| {
        let answer = project.mir("", argv);
        assert_eq!(answer[0], 0, "{argv:?} {answer}");
        answer[1].as_str().unwrap().to_owned()
    };
    let lesson = |subject: &str| {
        let insert = "memory insert --predicate lesson --subject";
        let mut argv: Vec<_> = insert.split(' ').collect();
        argv.extend([subject, "--object", "Look first."]);
        ok(&argv);
    };
    let render = |target: &str, file: &str| {
        let argv = ["memory", "render", "--target", target, "--output-path"];
        ok(&[&argv[..], &[file, "--apply"]].concat());
    };
    // Without a store the two files are only documents.
    assert!(ok(&["check", "docs"]).ends_with("0 findings, 0 warnings\n"));

    ok(&["migrate", "up"]);
    lesson("cedar-1");
    ok(&["memory", "ingest-md", "docs/notes/cedar.md"]);
    ok(&["memory", "ingest-md", "docs/old/pine.md"]);
    let old = ok(&["check", "docs"]);
    for file in ["docs/memory-map.md:1", "tasks/lessons.md:1"] {
        let line = format!("{file}: warning: old generated file: the memory store holds");
        assert!(old.contains(&line), "{old}");
    }
    assert!(old.ends_with("0 findings, 2 warnings\n"), "{old}");

    render("memory-map", "docs/memory-map.md");
    render("lessons", "tasks/lessons.md");
    let before = store(&project.root);
    assert!(ok(&["check", "docs"]).ends_with("0 findings, 0 warnings\n"));
    assert_eq!(store(&project.root), before);

    lesson("cedar-2");
    let old = ok(&["check", "docs"]);
    assert!(old.contains("tasks/lessons.md:4: warning: old"), "{old}");
    assert!(old.ends_with("0 findings, 1 warning\n"), "{old}");
}

#[test]
fn the_project_says_what_its_memory_map_leaves_out() {
    let files = json!({
        "docs/memory-map.md": "# Map\n",
        "docs/notes/cedar.md": "---\ntitle: Cedar\nkeywords: [cedar]\n---\n# Cedar\n",
        "docs/old/pine.md": "---\ntitle: Pine\nkeywords: [pine]\n---\n# Pine\n"
    });
    let project = Project::new(&fixture(), &files, true);
    let render = "memory render --target memory-map --output-path docs/memory-map.md --apply";
    let calls = ["migrate up", "memory ingest-md docs/notes/cedar.md"];
    for call in calls
        .into_iter()
        .chain(["memory ingest-md docs/old/pine.md", render])
    {
        let argv: Vec<_> = call.split(' ').collect();
        let answer = project.mir("", &argv);
        assert_eq!(answer[0], 0, "{call} {answer}");
    }
    let policy = json!({"schema_version": 1, "documents": {"memory_map_exclude": ["docs/old/"]}});
    project.write(&json!({"harness/project-policy.json": policy.to_string()}));
    let map = || fs::read_to_string(project.root.join("docs/memory-map.md")).unwrap();
    let warnings = || {
        let answer = project.mir("", &["check", "docs", "--json"]);
        let answer: Value = serde_json::from_str(answer[1].as_str().unwrap()).unwrap();
        answer["warnings"].as_array().unwrap().len()
    };
    assert!(map().contains("docs/old/pine.md"));
    assert_eq!(warnings(), 1);
    // The command that the warning names follows the same setting.
    let argv: Vec<_> = render.split(' ').collect();
    assert_eq!(project.mir("", &argv)[0], 0);
    assert!(map().contains("docs/notes/cedar.md") && !map().contains("docs/old/pine.md"));
    assert_eq!(warnings(), 0);
    // An explicit list stands above it, and a broken setting is no empty one.
    let mut all = argv.clone();
    all.extend(["--exclude-path", "docs/none"]);
    assert_eq!(project.mir("", &all)[0], 0);
    assert!(map().contains("docs/old/pine.md"));
    let broken = json!({"schema_version": 1, "documents": {"memory_map_exclude": "docs/old/"}});
    project.write(&json!({"harness/project-policy.json": broken.to_string()}));
    let before = map();
    assert_eq!(project.mir("", &argv)[0], 2);
    assert_eq!(map(), before);
}
