//! The same global settings of Claude Code and Codex on another computer. The values live in a
//! profile folder that somebody else keeps; this module holds the format and the rule for a computer
//! that already has settings: what a person wrote there stays, what is missing is added, and what an
//! earlier apply wrote and nobody changed is renewed.
//!
//! Every message of this module names files, key paths and states. It never carries a value, neither
//! of the computer nor of the profile, because a settings file can hold a secret.
pub(crate) mod cli;
mod document;
mod json_text;
mod merge;
mod plan;
mod profile;
mod receipt;
mod render;
mod screen;
mod store;
mod target;
mod toml_text;
mod unlisted;

pub use cli::run;
pub use plan::{Plan, State, Unit, Unlisted, plan};
pub use store::{Applied, Restore, Restored, apply, apply_with, restore};

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    path::{Path, PathBuf},
};

/// The largest file that is read, in the profile and on the computer.
const FILE_BYTES: u64 = 1_048_576;

/// Why nothing was done. The text holds no value.
#[derive(Debug)]
pub struct Refusal(String);

impl Refusal {
    fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(&self.0)
    }
}

type Checked<T> = Result<T, Refusal>;

/// The system that a plan is for. It is a parameter, so that one computer can test all three.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum System {
    Macos,
    Linux,
    Windows,
}

impl System {
    pub const ALL: [Self; 3] = [Self::Macos, Self::Linux, Self::Windows];

    pub fn current() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else if cfg!(target_os = "macos") {
            Self::Macos
        } else {
            Self::Linux
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Macos => "macos",
            Self::Linux => "linux",
            Self::Windows => "windows",
        }
    }

    fn find(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|system| system.name() == name)
    }
}

/// The home folder that a unit belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Home {
    Claude,
    Codex,
    Mir,
}

impl Home {
    const ALL: [Self; 3] = [Self::Claude, Self::Codex, Self::Mir];

    pub fn name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Mir => "mir",
        }
    }
}

/// The folders of one account. Nothing outside the last four is written.
#[derive(Clone, Debug)]
pub struct Homes {
    pub home: PathBuf,
    pub claude: PathBuf,
    pub codex: PathBuf,
    pub mir: PathBuf,
    pub state: PathBuf,
}

impl Homes {
    fn of(&self, home: Home) -> &Path {
        match home {
            Home::Claude => &self.claude,
            Home::Codex => &self.codex,
            Home::Mir => &self.mir,
        }
    }
}

/// What a plan is made from. The digest covers all of it but `unlisted`, which changes no unit.
#[derive(Clone, Debug)]
pub struct Request {
    pub profile: PathBuf,
    pub system: System,
    pub host: Option<String>,
    pub values: BTreeMap<String, String>,
    pub take: BTreeSet<String>,
    pub homes: Homes,
    /// Also list what the computer has and the profile does not name.
    pub unlisted: bool,
}
