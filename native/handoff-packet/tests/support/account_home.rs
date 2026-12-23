//! A fixture account home for spawned binaries. The shipped code takes the home from the account
//! and never from HOME, so a Unix child gets an interposed `getpwuid_r` and a Windows child its
//! USERPROFILE. A test that spawns a hook on an Agent or Task event uses this: otherwise the
//! child may read the account file of the machine.
#![allow(dead_code)]

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

/// A deployed routing lock of the older contract. It blocks every ordinary agent and allows the
/// Codex launcher, so a result that follows it differs from every expected one.
pub const STALE_LOCK: &str =
    r#"{"policy":{"delegation":{"mode":"force_codex","claude_sub_agent_codex_launch":"allowed"}}}"#;

pub struct AccountHome {
    _temp: tempfile::TempDir,
    home: PathBuf,
}

impl AccountHome {
    pub fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        // Windows canonical paths carry a verbatim prefix that USERPROFILE never has.
        let home = if cfg!(windows) {
            temp.path().to_owned()
        } else {
            temp.path().canonicalize().unwrap()
        };
        Self { _temp: temp, home }
    }

    pub fn path(&self) -> &Path {
        &self.home
    }

    /// The account-wide policy file, whether or not it exists.
    pub fn file(&self) -> PathBuf {
        self.home
            .join(".mir")
            .join("model-routing")
            .join("sub-agent-policy.json")
    }

    /// Replace the account file, or remove it.
    pub fn set(&self, text: Option<&str>) {
        let file = self.file();
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        match text {
            Some(text) => fs::write(file, text).unwrap(),
            None if file.exists() => fs::remove_file(file).unwrap(),
            None => {}
        }
    }

    /// Give the child this account. Call it after `env_clear`.
    pub fn apply<'a>(&self, command: &'a mut Command) -> &'a mut Command {
        #[cfg(windows)]
        command.env("USERPROFILE", &self.home);
        #[cfg(unix)]
        command
            .env("FIXTURE_ACCOUNT_HOME", &self.home)
            .env(probe::VARIABLE, &*probe::LIBRARY);
        command
    }

    /// As `apply`, for a child that starts system programs. A host without System Integrity
    /// Protection, such as a hosted runner, hands the variable on to them, and the loader ends an
    /// arm64e program that gets an arm64 library. Here the child takes the variable away again,
    /// so what it starts looks up the real account: only for a child that starts nothing of ours.
    #[cfg(unix)]
    pub fn apply_to_child_only<'a>(&self, command: &'a mut Command) -> &'a mut Command {
        self.apply(command).env("FIXTURE_ACCOUNT_CHILD_ONLY", "1")
    }
}

#[cfg(unix)]
mod probe {
    use std::{
        fs,
        path::{Path, PathBuf},
        process::Command,
        sync::LazyLock,
    };

    #[cfg(not(any(target_os = "macos", all(target_os = "linux", target_env = "gnu"))))]
    compile_error!("these tests need a dynamic loader that can interpose getpwuid_r");

    pub const VARIABLE: &str = if cfg!(target_os = "macos") {
        "DYLD_INSERT_LIBRARIES"
    } else {
        "LD_PRELOAD"
    };

    const SOURCE: &str = r#"
#include <pwd.h>
#include <stdlib.h>
#include <string.h>
#ifdef __APPLE__
#define HOME_LOOKUP fixture_getpwuid_r
#else
#define HOME_LOOKUP getpwuid_r
#endif
int HOME_LOOKUP(uid_t uid, struct passwd *pwd, char *buf, size_t len,
                struct passwd **result) {
    const char *home = getenv("FIXTURE_ACCOUNT_HOME");
    if (!home || strlen(home) >= len) abort();
    memset(pwd, 0, sizeof(*pwd));
    strcpy(buf, home);
    pwd->pw_dir = buf;
    pwd->pw_uid = uid;
    *result = pwd;
    return 0;
}
__attribute__((constructor)) static void child_only(void) {
    if (!getenv("FIXTURE_ACCOUNT_CHILD_ONLY")) return;
    unsetenv("DYLD_INSERT_LIBRARIES");
    unsetenv("LD_PRELOAD");
}
#ifdef __APPLE__
__attribute__((used, section("__DATA,__interpose")))
static const void *const interpose[] = { &fixture_getpwuid_r, &getpwuid_r };
#endif
"#;

    /// Built once for each test process, then renamed over the last one.
    pub static LIBRARY: LazyLock<PathBuf> = LazyLock::new(|| {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
        let name = |extension| dir.join(format!("account-home-{}.{extension}", std::process::id()));
        let (source, built) = (name("c"), name("so"));
        fs::write(&source, SOURCE).unwrap();
        let mut compiler = Command::new("/usr/bin/cc");
        if cfg!(target_os = "macos") {
            compiler.arg("-dynamiclib");
        } else {
            compiler.args(["-shared", "-fPIC"]);
        }
        let output = compiler.arg(&source).arg("-o").arg(&built).output();
        let output = output.unwrap();
        assert!(output.status.success(), "{output:?}");
        fs::remove_file(source).unwrap();
        let library = dir.join("account-home.so");
        fs::rename(built, &library).unwrap();
        library
    });
}
