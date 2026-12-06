#[cfg(unix)]
use std::{
    fs,
    io::{self, Write},
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

#[cfg(unix)]
#[allow(dead_code)]
pub(crate) const ID: &str = "0123456789abcdef0123456789abcdef";
#[cfg(unix)]
#[allow(dead_code)]
pub(crate) const BRANCH: &str = "mir-dispatch/0123456789abcdef0123456789abcdef";
#[cfg(unix)]
#[allow(dead_code)]
pub(crate) const BRIEF: &str = "Dispatch fixture\n\nAPI_TOKEN=example\n";

#[cfg(unix)]
#[allow(dead_code)]
pub(crate) struct Seed {
    pub(crate) temp: tempfile::TempDir,
    pub(crate) root: PathBuf,
}

#[cfg(unix)]
fn scratch() -> PathBuf {
    // Sandboxed builds can select a writable scratch base without a runtime path handoff.
    let scratch = option_env!("MIR_ACCOUNT_WORKTREE_TEST_TMPDIR")
        .map_or_else(std::env::temp_dir, |base| {
            assert!(
                Path::new(base).is_absolute(),
                "MIR_ACCOUNT_WORKTREE_TEST_TMPDIR must be absolute"
            );
            PathBuf::from(base)
        })
        .canonicalize()
        .unwrap();
    for ancestor in scratch.ancestors() {
        assert!(
            fs::read_dir(ancestor)
                .unwrap()
                .all(|entry| !entry.unwrap().file_name().eq_ignore_ascii_case(".git")),
            "fixture scratch has a Git ancestor: {}",
            ancestor.display()
        );
    }
    scratch
}

#[cfg(unix)]
fn fixture_temp() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("mir-account-worktree-'")
        .tempdir_in(scratch())
        .unwrap()
}

#[cfg(unix)]
pub(crate) fn write_new(path: impl AsRef<Path>, bytes: impl AsRef<[u8]>) {
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .unwrap()
        .write_all(bytes.as_ref())
        .unwrap();
}

#[cfg(unix)]
#[allow(dead_code)]
impl Seed {
    pub(crate) fn new() -> Self {
        Self::init(false)
    }

    pub(crate) fn separate() -> Self {
        Self::init(true)
    }

    fn init(separate: bool) -> Self {
        let temp = fixture_temp();
        let root = temp.path().join("checkout");
        let home = temp.path().join("home");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&home).unwrap();
        let seed = Self { temp, root };
        let mut init = vec!["init", "-q", "--template="];
        let common = seed.temp.path().join("common");
        if separate {
            init.extend(["--separate-git-dir", common.to_str().unwrap()]);
        }
        seed.git(&init);
        seed.git(&["config", "user.name", "Fixture"]);
        seed.git(&["config", "user.email", "fixture@example.invalid"]);
        write_new(seed.root.join("tracked"), b"original\0bytes\n");
        fs::create_dir(seed.root.join("nested")).unwrap();
        write_new(seed.root.join("nested/text"), b"tracked text\n");
        symlink("tracked", seed.root.join("tracked-link")).unwrap();
        seed.git(&["add", "."]);
        seed.git(&["commit", "-qm", "fixture"]);
        seed
    }

    pub(crate) fn git(&self, args: &[&str]) -> String {
        self.git_text(None, args)
    }

    pub(crate) fn git_text(&self, linked: Option<&Path>, args: &[&str]) -> String {
        self.git_with_stdin(linked, args, Stdio::null())
    }

    pub(crate) fn git_with_stdin(
        &self,
        linked: Option<&Path>,
        args: &[&str],
        stdin: Stdio,
    ) -> String {
        let root = if let Some(tree) = linked {
            assert_eq!(tree, self.tree());
            tree
        } else {
            &self.root
        };
        assert_eq!(root.canonicalize().unwrap(), root);
        let output = self
            .command(Path::new("/usr/bin/git"))
            .arg("-C")
            .arg(root)
            .args(["-c", "core.hooksPath=/dev/null"])
            .args(["-c", "protocol.allow=never"])
            .args(["-c", "maintenance.auto=false"])
            .args(args)
            .stdin(stdin)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    pub(crate) fn invalid_checkout_base(&self) -> String {
        let blob = self.git(&["rev-parse", "HEAD:tracked"]);
        let input = self.temp.path().join("mktree-input");
        write_new(&input, format!("100644 blob {blob}\t.GIT\n"));
        let tree = self.git_with_stdin(None, &["mktree"], fs::File::open(input).unwrap().into());
        let commit = self.git(&["commit-tree", &tree, "-m", "invalid checkout"]);
        self.git(&["update-ref", "HEAD", &commit]);
        commit
    }

    pub(crate) fn tree(&self) -> PathBuf {
        self.root.join(".mir/dispatch-worktrees").join(ID)
    }

    pub(crate) fn scratch(&self) -> PathBuf {
        self.root.join(".mir/dispatch-verify").join(ID)
    }

    pub(crate) fn admin(&self) -> PathBuf {
        self.root.join(".git/worktrees").join(ID)
    }

    pub(crate) fn occupy(&self, slot: &str) -> PathBuf {
        let path = match slot {
            "worktree" => self.tree(),
            "scratch" => self.scratch(),
            "admin" => self.admin(),
            "reflog" => {
                let log = self.root.join(".git/logs/refs/heads").join(BRANCH);
                fs::create_dir_all(log.parent().unwrap()).unwrap();
                write_new(&log, b"stale reflog");
                return log;
            }
            "branch" | "packed" => {
                self.git(&["-c", "core.logAllRefUpdates=false", "branch", BRANCH]);
                let loose = self.root.join(".git/refs/heads").join(BRANCH);
                assert!(loose.is_file());
                assert!(!self.root.join(".git/logs/refs/heads").join(BRANCH).exists());
                if slot == "packed" {
                    self.git(&["pack-refs", "--all", "--prune"]);
                    assert!(!loose.exists());
                }
                return self.root.join(".git");
            }
            _ => panic!("unknown fixture slot {slot}"),
        };
        fs::create_dir_all(&path).unwrap();
        write_new(path.join("canary"), b"foreign");
        path
    }

    pub(crate) fn unsupported_metadata(&self, key: &str, value: &str) {
        let git = self.root.join(".git");
        match key {
            "alternates" | "http-alternates" => {
                fs::create_dir(self.temp.path().join("objects")).unwrap();
                write_new(
                    git.join("objects/info").join(key),
                    self.temp
                        .path()
                        .join("objects")
                        .as_os_str()
                        .as_encoded_bytes(),
                );
            }
            "promisor-pack" => {
                write_new(git.join("objects/pack/pack-fixture.promisor"), b"");
            }
            _ => {
                self.git(&["config", key, value]);
            }
        }
    }

    fn command(&self, program: &Path) -> Command {
        let mut command = Command::new(program);
        fixture_environment(&mut command);
        command
            .current_dir(self.temp.path())
            .env("HOME", self.temp.path().join("home"))
            .env("XDG_CONFIG_HOME", self.temp.path().join("home/.config"))
            .env("GIT_CEILING_DIRECTORIES", self.temp.path());
        command
    }

    pub(crate) fn script(&self, name: &str, script: &str) -> PathBuf {
        assert!(
            name.split('/').all(|part| !matches!(part, "" | "." | "..")),
            "expected a normal relative script path: {name:?}"
        );
        let path = self.temp.path().join(name);
        write_new(&path, format!("#!/bin/sh\nset -e\n{script}"));
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        path
    }

    pub(crate) fn prepare_closed_git(&self) -> (String, [PathBuf; 2]) {
        let hooks = self.temp.path().join("hooks");
        fs::create_dir(&hooks).unwrap();
        let markers = ["post-index-change", "reference-transaction"].map(|name| {
            let marker = self.temp.path().join(format!("{name}-ran"));
            let escaped = marker.to_str().unwrap().replace('\'', "'\\''");
            let hook = self.script(&format!("hooks/{name}"), &format!(": >> '{escaped}'\n"));
            let output = self.command(&hook).output().unwrap();
            assert!(output.status.success(), "{output:?}");
            fs::remove_file(&marker).unwrap();
            marker
        });
        self.git(&["config", "core.hooksPath", hooks.to_str().unwrap()]);
        let base = self.git(&["rev-parse", "HEAD"]);
        let tracked = self.root.join("tracked");
        fs::remove_file(&tracked).unwrap();
        write_new(tracked, b"replacement");
        self.git(&["add", "tracked"]);
        let replacement = {
            let tree = self.git(&["write-tree"]);
            self.git(&["commit-tree", &tree, "-m", "replacement"])
        };
        self.git(&["replace", &base, &replacement]);

        self.script("git", "exit 29\n");
        write_new(
            self.temp.path().join("gitconfig"),
            b"[core]\n\tsymlinks = false\n",
        );
        (base, markers)
    }

    pub(crate) fn closed_git_probe(&self) -> PathBuf {
        self.script(
            "launch-probe",
            r#"[ ! -e /dev/fd/41 ]
[ -z "${HOME+x}" ]
[ "$PWD" = "${0%/*}/checkout" ]
[ "$1" = "--git-dir" ]
[ "$2" = "$PWD/.git" ]
[ "$3" = "--work-tree" ]
[ "$4" = "$PWD" ]
[ "$6" = "core.hooksPath=/dev/null" ]
[ "$8" = "core.fsmonitor=false" ]
[ "${10}" = "protocol.allow=never" ]
[ "${12}" = "submodule.recurse=false" ]
[ "${14}" = "checkout.workers=1" ]
"#,
        )
    }

    pub(crate) fn tracked_evidence(&self) {
        for (path, bytes) in [
            (".mir/repo-profile.toml", b"tracked profile".as_slice()),
            (".mir-dispatch/brief.md", b"tracked brief"),
            (".mir-dispatch/status.json", b"tracked status"),
        ] {
            let path = self.root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            write_new(path, bytes);
        }
        let executable = self.root.join("executable");
        write_new(&executable, b"#!/bin/sh\nexit 0\n");
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
        self.git(&["add", ".mir", ".mir-dispatch", "executable"]);
        self.git(&["commit", "-qm", "tracked evidence"]);
        let profile = self.root.join(".mir/repo-profile.toml");
        fs::remove_file(&profile).unwrap();
        write_new(&profile, b"fixture profile\n");
        fs::set_permissions(&profile, fs::Permissions::from_mode(0o640)).unwrap();
    }
}

#[cfg(unix)]
pub(crate) fn snapshot(path: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    fn walk(root: &Path, dir: &Path, entries: &mut Vec<(PathBuf, Vec<u8>)>) -> io::Result<()> {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            let relative = path.strip_prefix(root).unwrap();
            if relative == Path::new(".git") {
                continue;
            }
            let kind = entry.file_type()?;
            if kind.is_dir() {
                entries.push((relative.to_owned(), vec![b'd']));
                walk(root, &path, entries)?;
            } else {
                let mut bytes = if kind.is_symlink() {
                    path.read_link()?.into_os_string().into_encoded_bytes()
                } else {
                    fs::read(&path)?
                };
                bytes.insert(0, if kind.is_symlink() { b'l' } else { b'f' });
                entries.push((relative.to_owned(), bytes));
            }
        }
        Ok(())
    }
    let mut entries = Vec::new();
    walk(path, path, &mut entries).unwrap();
    entries.sort();
    entries
}

#[cfg(unix)]
fn fixture_environment(command: &mut Command) {
    // The child recomputes this environment, so it inherits the parent's scratch base.
    let scratch = scratch();
    let empty_home = scratch.join("unused-git-home");
    assert!(!empty_home.exists());
    command
        .env_clear()
        .env("TMPDIR", &scratch)
        .env("HOME", &empty_home)
        .env("XDG_CONFIG_HOME", &empty_home)
        .env("PATH", "/usr/bin:/bin")
        .env("LC_ALL", "C")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_AUTHOR_DATE", "2001-02-03T04:05:06Z")
        .env("GIT_COMMITTER_DATE", "2001-02-03T04:05:06Z");
}

#[cfg(unix)]
const CLOSED_DECOYS: [(&str, &str); 8] = [
    ("PATH", ".."),
    ("GIT_DIR", "../wrong-dir"),
    ("GIT_WORK_TREE", "../wrong-tree"),
    ("GIT_CONFIG_PARAMETERS", "bad config"),
    ("GIT_CONFIG_GLOBAL", "../gitconfig"),
    ("HOME", "../wrong-home"),
    ("DYLD_FIXTURE_DECOY", "1"),
    ("LD_FIXTURE_DECOY", "1"),
];

#[cfg(unix)]
pub(crate) fn child_command(module: &str, name: &str, closed: bool) -> Command {
    let executable = std::env::current_exe().unwrap();
    let mut command = if closed {
        let mut bash = Command::new("/bin/bash");
        bash.args([
            "--noprofile",
            "--norc",
            "-ec",
            "exec 41</dev/null\nexec \"$@\"",
            "fixture",
        ])
        .arg(&executable);
        bash
    } else {
        Command::new(executable)
    };
    fixture_environment(&mut command);
    if closed {
        command.envs(CLOSED_DECOYS);
    }
    let qualified = module.split_once("::").map_or_else(
        || name.to_owned(),
        |(_, module)| format!("{module}::{name}"),
    );
    command
        .current_dir("/")
        .args(["--exact", &qualified, "--nocapture"]);
    command
}

#[cfg(unix)]
#[allow(dead_code)]
pub(crate) fn assert_legacy_environment() {
    // The legacy helper inherits this process's environment when it invokes Git.
    let mut expected = Command::new("/usr/bin/git");
    fixture_environment(&mut expected);
    let mut actual = std::env::vars_os()
        .filter(|(key, _)| key != "FIXTURE_PARITY")
        .collect::<std::collections::BTreeMap<_, _>>();
    for (key, value) in expected.get_envs() {
        assert_eq!(actual.remove(key).as_deref(), value, "{key:?}");
    }
    assert!(
        actual.is_empty(),
        "unexpected environment keys: {:?}",
        actual.keys()
    );
}

#[cfg(unix)]
#[allow(dead_code)]
pub(crate) fn assert_closed_decoys() {
    // The system loader may strip DYLD_* before the test binary starts.
    for (key, value) in &CLOSED_DECOYS[..6] {
        assert_eq!(std::env::var(key).as_deref(), Ok(*value));
    }
    assert!(fs::metadata("/dev/fd/41").is_ok());
}

#[cfg(unix)]
const CHILD_COMPLETED: &str = "fixture assertions completed";

#[cfg(unix)]
pub(crate) fn child_completed() {
    println!("\n{CHILD_COMPLETED}");
}

#[cfg(unix)]
pub(crate) fn passed_once(output: &Output) {
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success()
            && stdout.lines().any(|line| line == "running 1 test")
            && stdout.lines().any(|line| {
                line.starts_with("test result: ok. 1 passed; 0 failed; 0 ignored;")
            })
            && stdout.lines().any(|line| line == CHILD_COMPLETED),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(unix)]
#[test]
fn script_writer_checks_local_names() {
    let mut output = child_command(module_path!(), "script_writer_child", false)
        .env("FIXTURE_SCRIPT_WRITER", "1")
        .output()
        .unwrap();
    passed_once(&output);
    let stdout = String::from_utf8(output.stdout).unwrap();
    for (from, to) in [
        ("running 1 test", "running 2 tests"),
        (
            "1 passed; 0 failed; 0 ignored",
            "0 passed; 0 failed; 0 ignored",
        ),
        (
            "1 passed; 0 failed; 0 ignored",
            "1 passed; 0 failed; 1 ignored",
        ),
    ] {
        assert!(stdout.contains(from));
        output.stdout = stdout.replace(from, to).into_bytes();
        assert!(std::panic::catch_unwind(|| passed_once(&output)).is_err());
    }
}

#[cfg(unix)]
#[test]
fn script_writer_child() {
    if std::env::var_os("FIXTURE_SCRIPT_WRITER").is_none() {
        return;
    }
    let seed = Seed::new();
    seed.script("existing", "exit 0\n");
    let target = Seed::new();
    let canary = target.root.join("tracked");
    symlink(&canary, seed.temp.path().join("alias")).unwrap();
    fs::create_dir(seed.temp.path().join("sub")).unwrap();
    let before = snapshot(seed.temp.path());
    let absolute = seed.temp.path().join("absolute");
    for name in [
        "",
        ".",
        "sub/./dot",
        "sub/../parent",
        absolute.to_str().unwrap(),
        "alias",
        "existing",
    ] {
        assert!(
            std::panic::catch_unwind(|| seed.script(name, "exit 29\n")).is_err(),
            "accepted script name {name:?}"
        );
    }
    assert_eq!(snapshot(seed.temp.path()), before);
    assert_eq!(fs::read(canary).unwrap(), b"original\0bytes\n");
    child_completed();
}
