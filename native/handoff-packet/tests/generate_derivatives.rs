#[path = "support/entries.rs"]
mod entries;
#[path = "../src/generate_derivatives/staging.rs"]
mod staging;
#[path = "support/umask.rs"]
mod umask;

use entries::{mode, symlink};
use handoff_packet::project_path::canonical;
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/derivatives");
const USAGE: &str = "usage: mir generate-derivatives --project-root <dir> [--check | --output-root <dir>] [--composition] [--platform posix|windows] [--shell git-bash|powershell|pwsh|cmd] (--check preserves content, modes, modification times and names; access times may advance)\n";

#[derive(Debug, PartialEq, Eq)]
enum Entry {
    Directory(u32),
    File(u32, Vec<u8>),
    Link(u32, PathBuf),
}

fn tree(root: &Path) -> BTreeMap<PathBuf, Entry> {
    fn walk(root: &Path, path: &Path, entries: &mut BTreeMap<PathBuf, Entry>) {
        let metadata = fs::symlink_metadata(path).unwrap();
        let mut mode = mode(&metadata);
        if root.starts_with(FIXTURES) {
            mode = umask::of_checkout(mode);
        }
        let entry = if metadata.is_symlink() {
            Entry::Link(mode, fs::read_link(path).unwrap())
        } else if metadata.is_dir() {
            for child in fs::read_dir(path).unwrap() {
                walk(root, &child.unwrap().path(), entries);
            }
            Entry::Directory(mode)
        } else {
            Entry::File(mode, fs::read(path).unwrap())
        };
        entries.insert(path.strip_prefix(root).unwrap().into(), entry);
    }

    let mut entries = BTreeMap::new();
    walk(root, root, &mut entries);
    entries
}

fn scratch() -> tempfile::TempDir {
    tempfile::tempdir_in(canonical(&std::env::temp_dir()).unwrap()).unwrap()
}

fn invocation(project: &Path, output: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_mir"));
    command
        // Windows renames no folder that somebody works in, so not the output folder itself.
        .current_dir(output.ancestors().skip(1).find(|p| p.is_dir()).unwrap())
        .arg("generate-derivatives")
        .arg("--output-root")
        .arg(output)
        .arg("--project-root")
        .arg(project);
    command
}

fn invoke(project: &Path, output: &Path) -> Output {
    invocation(project, output).output().unwrap()
}

fn success(result: Output) {
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(result.stderr.is_empty());
}

fn refusal(result: Output, code: i32, diagnostic: &str) {
    assert_eq!(result.status.code(), Some(code), "{result:?}");
    assert_eq!(String::from_utf8_lossy(&result.stderr), diagnostic);
    assert!(result.stdout.is_empty());
}

fn assert_tree(actual: BTreeMap<PathBuf, Entry>, expected: BTreeMap<PathBuf, Entry>, name: &OsStr) {
    assert_eq!(
        actual.keys().collect::<Vec<_>>(),
        expected.keys().collect::<Vec<_>>(),
        "{name:?}"
    );
    for (path, entry) in expected {
        assert_eq!(
            actual.get(&path),
            Some(&entry),
            "{name:?}: {}",
            path.display()
        );
    }
}

const SUCCESS_CASES: &[&str] = &[
    "adopter",
    "catalog-fallback",
    "contract-directory",
    "hook-v1",
    "nested",
    "obsolete-mirrors",
    "root",
    "scalar-values",
];

const FAILURE_CASES: &[&str] = &[
    "bad-catalog-item",
    "bad-hook-definition",
    "bad-hook-group",
    "bad-hook-json",
    "bad-hook-registration",
    "bad-mcp-json",
    "file-traversal",
    "float-tie",
    "invalid-mcp-args",
    "invalid-name",
    "invalid-platform-shell",
    "invalid-tools",
    "missing-agent",
    "missing-mcp-command",
    "missing-mcp-servers",
    "missing-root",
    "quoted-name-lf",
    "quoted-tools-lf",
    "renderer-failure",
    "surrogate-catalog",
];

#[test]
fn fixture_inventory_is_complete() {
    let actual: BTreeSet<_> = fs::read_dir(FIXTURES)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    let expected = SUCCESS_CASES
        .iter()
        .chain(FAILURE_CASES)
        .chain(&[
            "in-place-fresh",
            "in-place-stale",
            "profile-cmd",
            "profile-git-bash",
            "profile-powershell",
            "profile-pwsh",
        ])
        .map(|&name| name.to_string())
        .collect();
    assert_eq!(actual, expected);
}

fn copy_nested_fixture(fixture: &Path, scratch: &Path) {
    let links: BTreeMap<String, BTreeMap<PathBuf, PathBuf>> =
        serde_json::from_slice(&fs::read(fixture.join("links.json")).unwrap()).unwrap();
    fs::create_dir(scratch).unwrap();
    for side in ["project", "expected"] {
        let copy = scratch.join(side);
        entries::copy(&fixture.join(side), &copy);
        umask::settle(&copy);
        for (path, target) in &links[side] {
            symlink(target, copy.join(path)).unwrap();
        }
    }
}

#[test]
fn frozen_trees_match_and_repeat() {
    let scratch = scratch();
    for &name in SUCCESS_CASES {
        let fixture = Path::new(FIXTURES).join(name);
        let case = scratch.path().join(name);
        let input = if name == "nested" {
            copy_nested_fixture(&fixture, &case);
            &case
        } else {
            &fixture
        };
        let project = input.join("project");
        let expected = input.join("expected");
        let readme = fs::read_to_string(fixture.join("README")).unwrap();
        let before = tree(&project);
        let first = case.join("first");
        let second = first.with_file_name("second");
        fs::create_dir_all(&second).unwrap();
        success(invoke(&project, &first));
        success(invoke(&project, &second));
        let mut frozen = tree(&expected);
        if name == "nested" {
            for entries in [&before, &frozen] {
                assert_eq!(
                    entries
                        .values()
                        .filter(|entry| matches!(entry, Entry::Link(..)))
                        .count(),
                    2,
                    "nested fixture must exercise both links"
                );
            }
        }
        if readme.contains("Frozen UTF-8 scalars:") {
            for entry in frozen.values_mut() {
                if let Entry::File(_, bytes) = entry {
                    *bytes = std::str::from_utf8(bytes)
                        .unwrap()
                        .replace("@U+00E9@", "\u{e9}")
                        .replace("@U+1F600@", "\u{1f600}")
                        .into_bytes();
                }
            }
        }
        if let Some(dirs) = readme
            .lines()
            .find_map(|line| line.strip_prefix("Empty output directories (mode 0755): "))
        {
            for dir in dirs.split(", ") {
                frozen
                    .entry(dir.into())
                    .or_insert(Entry::Directory(entries::bits(0o755)));
            }
        }
        assert_tree(tree(&first), frozen, OsStr::new(name));
        assert_tree(tree(&second), tree(&first), OsStr::new(name));
        assert_tree(tree(&project), before, OsStr::new(name));
    }
}

#[test]
fn output_inside_project_is_usage_error() {
    let scratch = scratch();
    let project = scratch.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("CLAUDE.md"), "# Project\n").unwrap();
    let inner_link = project.join("inner-link");
    symlink(scratch.path(), &inner_link).unwrap();
    let outer_link = scratch.path().join("outer-link");
    symlink(&project, &outer_link).unwrap();
    let before = tree(scratch.path());
    for output in [
        &project,
        &project.join("new"),
        &project.join("../project/new"),
        &inner_link,
        &outer_link,
        &outer_link.join("missing/new"),
    ] {
        refusal(invoke(&project, output), 2, USAGE);
    }
    assert_eq!(tree(scratch.path()), before);
}

#[test]
fn other_arguments_are_usage_errors() {
    let scratch = scratch();
    let output = scratch.path().join("output");
    let project = scratch.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("CLAUDE.md"), "# Project\n").unwrap();
    let before = tree(&project);
    let flags = [
        OsStr::new("--project-root"),
        project.as_os_str(),
        OsStr::new("--output-root"),
        output.as_os_str(),
    ];
    for args in [
        vec![],
        flags[2..].to_vec(),
        flags[..3].to_vec(),
        [flags.as_slice(), &[OsStr::new("--check")]].concat(),
        [flags.as_slice(), &flags[..2]].concat(),
    ] {
        let result = Command::new(env!("CARGO_BIN_EXE_mir"))
            .current_dir(scratch.path())
            .arg("generate-derivatives")
            .args(args)
            .output()
            .unwrap();
        refusal(result, 2, USAGE);
        assert!(!output.exists());
        assert_eq!(tree(&project), before);
    }
}

#[test]
fn rejects_unsafe_inputs_and_outputs_before_writing() {
    let scratch = scratch();
    let project = scratch.path().join("project");
    fs::create_dir(&project).unwrap();
    let contract = project.join("CLAUDE.md");
    let output = scratch.path().join("output");
    let data = "# Project\n";
    fs::write(&contract, data).unwrap();

    let outside = scratch.path().join("outside.md");
    let backing = scratch.path().join("output-backing");
    let output_link = scratch.path().join("output-link");
    let project_link = scratch.path().join("project-link");
    for (name, path, detail) in [
        (
            "file output",
            output.as_path(),
            "output root must be an empty directory",
        ),
        (
            "nonempty output",
            &output,
            "output root must be an empty directory",
        ),
        ("output link", &output_link, "symlink or reparse point"),
        ("input link", &contract, "symlink or reparse point"),
        (
            "input ancestor link",
            &project_link,
            "symlink or reparse point",
        ),
        ("oversize", Path::new("CLAUDE.md"), "input exceeds 1 MiB"),
        (
            "outside catalog",
            Path::new("../outside.md"),
            "input path is outside the project",
        ),
    ] {
        let mut observed_output = output.as_path();
        let mut observed_project = project.as_path();
        match name {
            "file output" => fs::write(&output, data).unwrap(),
            "nonempty output" => {
                let stale = output.join(".agents/skills/example");
                fs::create_dir_all(&stale).unwrap();
                fs::write(stale.join("SKILL.md"), data).unwrap();
            }
            "output link" => {
                observed_output = &output_link;
                fs::create_dir(&backing).unwrap();
                symlink(&backing, observed_output).unwrap();
            }
            "input link" => {
                fs::rename(&contract, &outside).unwrap();
                symlink(&outside, &contract).unwrap();
            }
            "input ancestor link" => {
                observed_project = &project_link;
                symlink(&project, observed_project).unwrap();
            }
            "oversize" => fs::write(&contract, vec![b'x'; 1024 * 1024 + 1]).unwrap(),
            "outside catalog" => {
                fs::write(&outside, "---\nname: outside\n---\nOutside fixture\n").unwrap();
                fs::create_dir(project.join("config")).unwrap();
                fs::create_dir(project.join(".mir")).unwrap();
                fs::write(
                    project.join(".mir/repo-profile.toml"),
                    "overlay_archetype = \"product_adopter\"\n",
                )
                .unwrap();
                fs::write(
                    project.join("config/repo-agent-management.json"),
                    r#"{"catalog":{"agents":{"a":{"source_path":"../outside.md"}}}}"#,
                )
                .unwrap();
            }
            _ => unreachable!(),
        }
        let before = tree(scratch.path());
        let diagnostic = format!("ERROR: {}: {detail}\n", path.display());
        refusal(invoke(observed_project, observed_output), 3, &diagnostic);
        assert_eq!(tree(scratch.path()), before, "{name}");
        match name {
            "file output" => fs::remove_file(&output).unwrap(),
            "nonempty output" => fs::remove_dir_all(&output).unwrap(),
            "input link" => {
                fs::remove_file(&contract).unwrap();
                fs::rename(&outside, &contract).unwrap();
            }
            "oversize" => fs::write(&contract, data).unwrap(),
            _ => {}
        }
    }
}

#[test]
fn absolute_catalog_path_within_project_preserves_source_name() {
    let scratch = scratch();
    let project = scratch.path().join("project");
    fs::create_dir_all(project.join("config")).unwrap();
    fs::create_dir(project.join(".mir")).unwrap();
    fs::write(project.join("CLAUDE.md"), "# Project\n").unwrap();
    fs::write(
        project.join(".mir/repo-profile.toml"),
        "overlay_archetype = \"product_adopter\"\n",
    )
    .unwrap();
    let agent = project.join("example.md");
    fs::write(&agent, "---\nname: example\n---\nBody\n").unwrap();
    let catalog = serde_json::json!({"catalog": {"agents": {"example": {"source_path": agent}}}});
    fs::write(
        project.join("config/repo-agent-management.json"),
        catalog.to_string(),
    )
    .unwrap();
    let output = scratch.path().join("output");
    success(invoke(&project, &output));
    // A record has `/` on every system.
    let source = agent.to_str().unwrap().replace('\\', "/");
    assert!(
        fs::read_to_string(output.join(".codex/agents/example.toml"))
            .unwrap()
            .starts_with(&format!("# GENERATED FILE: edit {source} and rerun "))
    );
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(output.join(".codex-sync/manifest.json")).unwrap())
            .unwrap();
    assert!(
        manifest["mappings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|mapping| {
                mapping["source"] == source
                    && mapping["targets"] == serde_json::json!([".codex/agents/example.toml"])
            })
    );
}

#[test]
fn shipped_renderer_is_the_recognized_one() {
    // Drift guard: the renderer this repository ships must be the one the port pins.
    let shipped = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../templates/common-harness/scripts/render-hook-configs.py");
    let scratch = scratch();
    let project = scratch.path().join("project");
    let renderer = project.join("templates/common-harness/scripts/render-hook-configs.py");
    fs::create_dir_all(renderer.parent().unwrap()).unwrap();
    fs::create_dir(project.join("config")).unwrap();
    fs::write(project.join("CLAUDE.md"), "# Project\n").unwrap();
    fs::copy(
        Path::new(FIXTURES).join("hook-v1/project/config/project-hooks.json"),
        project.join("config/project-hooks.json"),
    )
    .unwrap();
    fs::copy(shipped, &renderer).unwrap();
    let output = scratch.path().join("output");
    success(invoke(&project, &output));
    // Codex also gets the text for Windows; the rest is what the earlier renderer wrote.
    let written = fs::read_to_string(output.join(".codex/hooks.json")).unwrap();
    let earlier =
        fs::read_to_string(Path::new(FIXTURES).join("hook-v1/expected/.codex/hooks.json")).unwrap();
    let (windows, rest): (Vec<_>, Vec<_>) = written
        .split_inclusive('\n')
        .partition(|line| line.contains("\"commandWindows\": "));
    assert_eq!(rest.concat(), earlier);
    assert_eq!(windows.len(), 1);
    let written: serde_json::Value = serde_json::from_str(&written).unwrap();
    assert_eq!(
        written["hooks"]["Stop"][0]["hooks"][0]["commandWindows"],
        concat!(
            r#""%ProgramFiles%\Git\bin\bash.exe" -c "r=$(git rev-parse --show-toplevel); "#,
            r#"export CLAUDE_PROJECT_DIR=$r; IFS=; set -f; exec bash $r/.claude/hooks/example.sh""#,
        )
    );
}

#[test]
fn unknown_renderer_would_touch_marker_but_is_never_run() {
    let scratch = scratch();
    let project = scratch.path().join("project");
    let renderer = project.join("templates/common-harness/scripts/render-hook-configs.py");
    fs::create_dir_all(renderer.parent().unwrap()).unwrap();
    fs::create_dir(project.join("config")).unwrap();
    fs::write(project.join("CLAUDE.md"), "# Project\n").unwrap();
    fs::write(project.join("config/project-hooks.json"), "{}\n").unwrap();
    fs::write(
        &renderer,
        concat!(
            "from pathlib import Path\n",
            "Path(__file__).resolve().parents[3].joinpath('marker').touch()\n",
            "Path.cwd().joinpath('marker').touch()\n",
        ),
    )
    .unwrap();
    let child_cwd = scratch.path().join("child-cwd");
    fs::create_dir(&child_cwd).unwrap();
    let before = tree(scratch.path());
    let output = scratch.path().join("output");
    let result = invocation(&project, &output)
        .current_dir(&child_cwd)
        .output()
        .unwrap();
    assert!(!project.join("marker").exists());
    assert!(!child_cwd.join("marker").exists());
    refusal(
        result,
        3,
        "ERROR: templates/common-harness/scripts/render-hook-configs.py: unrecognized project hook renderer\n",
    );
    assert_eq!(tree(scratch.path()), before);
}

fn assert_error_fixture(name: &str) {
    let scratch = scratch();
    let fixture = Path::new(FIXTURES).join(name);
    let project = fixture.join("project");
    let before = tree(&project);
    let output = scratch.path().join(name).join("output");
    let ancestors = tree(scratch.path());
    let readme = fs::read_to_string(fixture.join("README")).unwrap();
    let code = ["Native exit status: ", "Python exit status: "]
        .into_iter()
        .find_map(|prefix| readme.lines().find_map(|line| line.strip_prefix(prefix)))
        .unwrap()
        .parse()
        .unwrap();
    let diagnostic = fs::read_to_string(fixture.join("native-stderr.txt")).unwrap();
    let mut command = invocation(&project, &output);
    if name == "invalid-platform-shell" {
        command.args(["--platform", "windows"]);
    }
    let expected = if diagnostic.starts_with("usage: ") {
        USAGE
    } else {
        &diagnostic
    };
    refusal(command.output().unwrap(), code, expected);
    assert_eq!(tree(scratch.path()), ancestors, "{name}");
    assert_eq!(tree(&project), before, "{name}");
}

#[test]
fn error_fixtures_are_atomic() {
    for &name in FAILURE_CASES {
        assert_error_fixture(name);
    }
}

#[test]
fn quoted_name_lf_is_invalid() {
    assert_error_fixture("quoted-name-lf");
}

#[test]
fn quoted_tools_lf_is_invalid() {
    assert_error_fixture("quoted-tools-lf");
}

#[test]
fn catalog_traversal_through_file_fails() {
    assert_error_fixture("file-traversal");
}

#[test]
fn surrogate_catalog_source_fails() {
    assert_error_fixture("surrogate-catalog");
}

#[test]
fn mcp_command_float_tie_is_refused() {
    assert_error_fixture("float-tie");
}

#[cfg(unix)]
fn project_for_publication(scratch: &Path) -> PathBuf {
    let project = scratch.join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("CLAUDE.md"), "# Project\n").unwrap();
    project
}

#[cfg(unix)]
fn publication_permission_error(result: Output, path: &Path) {
    refusal(
        result,
        3,
        &format!("ERROR: {}: permission denied\n", path.display()),
    );
}

#[cfg(unix)]
#[test]
fn unwritable_output_parent_preserves_existing_root() {
    let scratch = scratch();
    let project = project_for_publication(scratch.path());
    let parent = scratch.path().join("blocked");
    let existing = parent.join("existing");
    fs::create_dir_all(&existing).unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&existing, fs::Permissions::from_mode(0o750)).unwrap();
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o555)).unwrap();
    let probe = parent.join("probe");
    if fs::create_dir(&probe).is_ok() {
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o755)).unwrap();
        return; // A privileged test runner can write through these permissions.
    }
    let before = tree(scratch.path());
    for output in [existing, parent.join("missing/output")] {
        publication_permission_error(invoke(&project, &output), &output);
        assert_eq!(tree(scratch.path()), before);
    }
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(unix)]
#[test]
fn staging_failure_removes_created_parents() {
    let scratch = scratch();
    let project = project_for_publication(scratch.path());
    let output = scratch.path().join("created/child/output");
    let before = tree(scratch.path());
    let child = invocation(&project, &output);
    let result = Command::new("/bin/sh")
        .current_dir(scratch.path())
        .args(["-c", "umask 222; exec \"$@\"", "sh"])
        .arg(child.get_program())
        .args(child.get_args())
        .output()
        .unwrap();
    if result.status.success() {
        return; // A privileged test runner can write through these permissions.
    }
    publication_permission_error(result, &output);
    assert_eq!(tree(scratch.path()), before);
}

#[test]
fn duplicate_agent_destination_is_refused() {
    let scratch = scratch();
    let project = scratch.path().join("project");
    let agents = project.join(".claude/agents");
    fs::create_dir_all(&agents).unwrap();
    fs::write(project.join("CLAUDE.md"), "# Project\n").unwrap();
    for name in ["first.md", "second.md"] {
        fs::write(agents.join(name), "---\nname: example\n---\nBody\n").unwrap();
    }
    let before = tree(scratch.path());
    refusal(
        invoke(&project, &scratch.path().join("created/output")),
        3,
        "ERROR: .codex/agents/example.toml: duplicate destination\n",
    );
    assert_eq!(tree(scratch.path()), before);
}

#[test]
fn staged_file_requires_exclusive_creation() {
    let scratch = scratch();
    let target = scratch.path().join("ordinary-file");
    fs::write(&target, "original").unwrap();
    let error = staging::write_file(&target, b"replacement", None).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read(&target).unwrap(), b"original");
}

#[test]
fn staging_rejects_aliases_on_case_insensitive_volumes() {
    use staging::Entry::{Directory, File, Link};

    let scratch = scratch();
    let probe = scratch.path().join("Probe");
    fs::create_dir(&probe).unwrap();
    let case_insensitive = scratch.path().join("probe").exists();
    let staging_root = scratch.path().join("stage");
    let entries = BTreeMap::from([
        (PathBuf::from("library"), Directory(None)),
        (
            PathBuf::from("library/Example"),
            File(b"first".to_vec(), None),
        ),
        (
            PathBuf::from("library/example"),
            File(b"second".to_vec(), None),
        ),
        (
            PathBuf::from("library/link"),
            Link {
                target: "example".into(),
                #[cfg(windows)]
                directory: false,
            },
        ),
    ]);
    let result = staging::stage(entries, &staging_root);
    if case_insensitive {
        assert_eq!(
            result.unwrap_err().kind(),
            std::io::ErrorKind::AlreadyExists
        );
        assert_eq!(
            fs::read(staging_root.join("library/Example")).unwrap(),
            b"first"
        );
    } else {
        result.unwrap();
        assert_eq!(
            fs::read(staging_root.join("library/example")).unwrap(),
            b"second"
        );
    }
    staging::make_removable(&staging_root);

    let entries = BTreeMap::from([
        (PathBuf::from("Example/one"), File(b"first".to_vec(), None)),
        (PathBuf::from("example/two"), File(b"second".to_vec(), None)),
    ]);
    let result = staging::stage(entries, &scratch.path().join("stage-dirs"));
    if case_insensitive {
        assert_eq!(
            result.unwrap_err().kind(),
            std::io::ErrorKind::AlreadyExists
        );
    } else {
        result.unwrap();
    }
}
