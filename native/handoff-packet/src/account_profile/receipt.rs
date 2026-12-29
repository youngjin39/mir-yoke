//! What this program wrote last on this computer, as digests: the proof that nobody changed it since.
use super::{
    Checked, Homes, Refusal,
    target::{Found, look},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

/// The name of the receipt among the files of a backup.
pub(super) const ID: &str = "receipt";
pub(super) const FILE: &str = "account-profile/receipt.json";
const SCHEMA: &str = "mir.account-profile-receipt@1";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Receipt {
    schema: String,
    /// The last host name that an apply was given.
    pub(super) host: Option<String>,
    /// By the complete path, because one account can have several home folders.
    pub(super) files: BTreeMap<String, Written>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Written {
    pub(super) id: String,
    pub(super) content: Content,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Content {
    /// A whole file: the digest of its text with LF, and the mode when the profile sets one.
    File {
        sha256: String,
        mode: Option<u32>,
    },
    Settings(Owned),
}

/// What this program wrote into a settings file that a person writes, too.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Owned {
    pub(super) leaves: Leaves,
    /// Maps and lists that it made, as key paths. An empty path is the file itself.
    pub(super) made: BTreeSet<String>,
    /// Hooks that it put into a group of their own.
    pub(super) groups: BTreeSet<String>,
}

/// By the key path as a JSON list.
pub(super) type Leaves = BTreeMap<String, Leaf>;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Leaf {
    Value(String),
    /// The entries that were added to a list.
    List(BTreeSet<String>),
    /// By event, matcher and command: the whole hook.
    Hooks(BTreeMap<String, String>),
}

impl Receipt {
    fn empty() -> Self {
        Self {
            schema: SCHEMA.to_owned(),
            host: None,
            files: BTreeMap::new(),
        }
    }

    /// The receipt and its bytes; without a file an empty one.
    pub(super) fn read(homes: &Homes) -> Checked<(Self, Option<Vec<u8>>)> {
        let wrong = |reason: &str| {
            Refusal::new(format!(
                "the receipt {FILE} in the state folder is {reason}; move it away to start without one"
            ))
        };
        match look(&homes.state, Path::new(FILE)) {
            Found::Missing => Ok((Self::empty(), None)),
            Found::Refused(reason) => Err(wrong(reason)),
            Found::File(held) => serde_json::from_slice::<Self>(&held.bytes)
                .ok()
                .filter(|receipt| receipt.schema == SCHEMA)
                .map(|receipt| (receipt, Some(held.bytes)))
                .ok_or_else(|| wrong("damaged")),
        }
    }

    pub(super) fn bytes(&self) -> Checked<Vec<u8>> {
        let mut bytes = serde_json::to_vec_pretty(self)
            .map_err(|_| Refusal::new("the receipt cannot be written as JSON"))?;
        bytes.push(b'\n');
        Ok(bytes)
    }
}
