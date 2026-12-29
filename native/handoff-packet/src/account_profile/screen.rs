//! What looks like a credential. A profile that carries one is refused. This is a net for mistakes and
//! no proof that a profile is clean. A finding names the file and the key, never the value.
use super::{
    Checked, Refusal,
    document::{Node, shown},
    render::{is_placeholder_only, names},
};
use regex::Regex;
use std::collections::BTreeSet;

/// Complete file names, compared in lower case.
const FILE_NAMES: [&str; 14] = [
    ".claude.json",
    ".credentials.json",
    ".env",
    ".git-credentials",
    ".netrc",
    ".npmrc",
    ".pypirc",
    "auth.json",
    "credentials",
    "credentials.json",
    "id_dsa",
    "id_ecdsa",
    "id_ed25519",
    "id_rsa",
];
const FILE_ENDINGS: [&str; 6] = [".env", ".key", ".keystore", ".p12", ".pem", ".pfx"];
/// Endings of a key name, without its separators and in lower case.
const KEY_ENDINGS: [&str; 15] = [
    "accesskey",
    "apikey",
    "authorization",
    "credential",
    "credentials",
    "passphrase",
    "passwd",
    "password",
    "passwords",
    "privatekey",
    "secret",
    "secretkey",
    "secrets",
    "signingkey",
    "token",
];
/// What a credential looks like in any text, whatever stands around it.
const SHAPES: [(&str, &str); 14] = [
    ("a private key", r"-----BEGIN [A-Z ]*PRIVATE KEY"),
    ("an API key", r"\bsk-[A-Za-z0-9_-]{20,}"),
    ("a GitHub token", r"\bgh[pousr]_[A-Za-z0-9]{20,}"),
    ("a GitHub token", r"\bgithub_pat_[A-Za-z0-9_]{20,}"),
    ("a GitLab token", r"\bglpat-[A-Za-z0-9_-]{16,}"),
    ("a Slack token", r"\bx(?:ox[a-z]|app)-[A-Za-z0-9-]{10,}"),
    ("an AWS key", r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b"),
    ("a Google key", r"\bAIza[0-9A-Za-z_-]{35}"),
    ("a registry token", r"\b(?:npm|hf)_[A-Za-z0-9]{30,}"),
    (
        "a signed web token",
        r"\beyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}\.",
    ),
    (
        "a bot token",
        r"\b[MNO][A-Za-z0-9_-]{23,25}\.[A-Za-z0-9_-]{6}\.[A-Za-z0-9_-]{27,}|\bbot[0-9]{8,}:[A-Za-z0-9_-]{30,}",
    ),
    (
        "a webhook address",
        r"discord(?:app)?\.com/api/webhooks/[0-9]|hooks\.slack\.com/(?:services|workflows)/[A-Z0-9]",
    ),
    (
        "a webhook address",
        r"\.webhook\.office\.com/webhookb2/[A-Za-z0-9]",
    ),
    (
        "an address with a password",
        r"\b[a-z][a-z0-9+.-]*://[^\s/:@{}$<>]+:[^\s/@{}$<>]+@",
    ),
];

pub(super) fn is_credential_file(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    FILE_NAMES.contains(&name.as_str())
        || name.starts_with(".env.")
        || FILE_ENDINGS.iter().any(|ending| name.ends_with(ending))
}

fn is_credential_key(key: &str) -> bool {
    let key: String = key
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|letter| letter.to_ascii_lowercase())
        .collect();
    KEY_ENDINGS.iter().any(|ending| key.ends_with(ending))
}

/// The shapes as compiled patterns.
pub(super) struct Shapes(Vec<(&'static str, Regex)>);

impl Shapes {
    pub(super) fn new() -> Checked<Self> {
        SHAPES
            .iter()
            .map(|(name, pattern)| Ok((*name, Regex::new(pattern)?)))
            .collect::<Result<_, regex::Error>>()
            .map(Self)
            .map_err(|_| Refusal::new("the credential patterns of this program are broken"))
    }

    pub(super) fn check(&self, file: &str, text: &str) -> Checked<()> {
        for (name, pattern) in &self.0 {
            if let Some(found) = pattern.find(text) {
                let line = text[..found.start()].matches('\n').count() + 1;
                return Err(Refusal::new(format!(
                    "{file} line {line} looks like it holds {name}; a profile carries no credential"
                )));
            }
        }
        Ok(())
    }
}

/// Refuses a credential key with a value of its own. The placeholders that such keys use are added to
/// `asked`: their values may come only from the command line.
pub(super) fn check_keys(file: &str, document: &Node, asked: &mut BTreeSet<String>) -> Checked<()> {
    walk(file, document, &mut Vec::new(), false, asked)
}

fn walk(
    file: &str,
    node: &Node,
    path: &mut Vec<String>,
    credential: bool,
    asked: &mut BTreeSet<String>,
) -> Checked<()> {
    match node {
        Node::Map(members) => {
            for (key, value) in members {
                path.push(key.clone());
                walk(
                    file,
                    value,
                    path,
                    credential || is_credential_key(key),
                    asked,
                )?;
                path.pop();
            }
        }
        Node::List(entries) => {
            for entry in entries {
                walk(file, entry, path, credential, asked)?;
            }
        }
        Node::Null | Node::Bool(_) => {}
        Node::Text(text) if credential && is_placeholder_only(text) => asked.extend(names(text)),
        _ if credential => {
            return Err(Refusal::new(format!(
                "{file}: the key {} looks like a credential and has a value; use a placeholder or leave it out",
                shown(path)
            )));
        }
        _ => {}
    }
    Ok(())
}
