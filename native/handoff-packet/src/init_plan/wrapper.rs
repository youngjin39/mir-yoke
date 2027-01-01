//! The account wrapper `scripts/mir.sh`: which texts count as the present one, and what a project
//! needs so that the Bash of Git on Windows can run it.

use super::convert::read_file;
use super::{Conversion, WRAPPER};
use crate::digest::sha256;
use crate::executor_verifier::matches;
use serde::Deserialize;
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::Path;

/// The release delivers this file, so that another program can judge a wrapper without a digest of
/// its own. The digests are of texts with LF.
const PRESENT: &str = include_str!("../../data/present-copies.json");
const ATTRIBUTES: &str = ".gitattributes";
const RULE: &[u8] = b"scripts/mir.sh text eol=lf\n";
const WINDOWS: &str = "windows";
/// Until 0.18 a copy of the whole template had a wrapper that starts the program that its receipt
/// names. The receipt of the central form names none, so after a conversion it only refuses.
const LAUNCHERS: [&str; 2] = [
    "bedadabbfa6800a16b33b854fa6293405d9d620d59bcbf8aa13da35f4a416223",
    "6e481d117e7ab007bce4f8072db7f530f6639ecbc0e663f7c2f26cf931e62e8c",
];

#[derive(Deserialize)]
struct Copies {
    files: BTreeMap<String, Vec<Copy>>,
}

#[derive(Deserialize)]
struct Copy {
    sha256: String,
    systems: Vec<String>,
}

fn listed(bytes: &[u8], holds: impl Fn(&Copy) -> bool) -> bool {
    let digest = sha256(bytes);
    serde_json::from_str::<Copies>(PRESENT).is_ok_and(|copies| {
        let copies = copies.files.get(WRAPPER).into_iter().flatten();
        copies
            .into_iter()
            .any(|copy| copy.sha256 == digest && holds(copy))
    })
}

/// The digest under which a release lists this text. Git gives a clone on Windows CR LF, and so does
/// a program of a project that writes text there. Any other difference stays one.
pub(super) fn published(bytes: &[u8]) -> String {
    sha256(&text(bytes, cfg!(windows)))
}

/// A text to compare, with the line ends of the release.
pub(super) fn text(bytes: &[u8], windows: bool) -> Cow<'_, [u8]> {
    if !windows || !bytes.contains(&b'\r') {
        return bytes.into();
    }
    let mut text = Vec::with_capacity(bytes.len());
    for (at, &byte) in bytes.iter().enumerate() {
        if byte != b'\r' || bytes.get(at + 1) != Some(&b'\n') {
            text.push(byte);
        }
    }
    text.into()
}

/// Whether this is a wrapper of the account, the present one or an earlier one.
pub(super) fn is_account(bytes: &[u8], windows: bool) -> bool {
    listed(&text(bytes, windows), |_| true)
}

/// A renewal puts the wrapper of the account in the place of an unchanged launcher of the template.
pub(super) fn replace_launcher(root: &Path, result: &mut Conversion) {
    if result.renewal.is_none() || result.operations.iter().any(|one| one.path == WRAPPER) {
        return;
    }
    let bytes = read_file(root, Path::new(WRAPPER));
    if let Ok(Some(bytes)) = bytes
        && LAUNCHERS.contains(&published(&bytes).as_str())
    {
        result.add_wrapper(root, Some(sha256(&bytes)));
    }
}

/// On Windows a project gets the wrapper that runs there, with the line ends that Bash needs. This
/// is a step of `mir init` alone: a project without it still has its jobs and its receipt.
pub(super) fn settle_for_windows(root: &Path, result: &mut Conversion) {
    let written = (result.operations.iter()).any(|operation| operation.path == WRAPPER);
    if !written {
        // A script of the project's own stays, and so does what cannot be read.
        let Ok(Some(bytes)) = read_file(root, Path::new(WRAPPER)) else {
            return;
        };
        if !is_account(&bytes, true) {
            return;
        }
        if !listed(&bytes, |copy| copy.systems.iter().any(|s| s == WINDOWS)) {
            result.add_wrapper(root, Some(sha256(&bytes)));
        }
    }
    let mut rules = Rules::default();
    let own = result.checked(read_file(root, Path::new(ATTRIBUTES)));
    if let Some(bytes) = &own {
        rules.read(bytes, &["scripts", "mir.sh"]);
    }
    // Git takes the file in the nearer folder first.
    if let Some(bytes) = result.checked(read_file(root, Path::new("scripts/.gitattributes"))) {
        rules.read(&bytes, &["mir.sh"]);
    }
    match rules.line_ends() {
        LineEnds::Lf => {}
        LineEnds::Other => result.add_note("wrapper-line-ends", ATTRIBUTES),
        LineEnds::Open => {
            let mut bytes = own.clone().unwrap_or_default();
            if !bytes.is_empty() && !bytes.ends_with(b"\n") {
                bytes.push(b'\n');
            }
            bytes.extend(RULE);
            result.add_write(ATTRIBUTES, bytes, own.as_deref().map(sha256));
        }
    }
}

#[derive(Debug, PartialEq)]
enum LineEnds {
    /// Bash gets LF: by a rule, or because Git changes nothing.
    Lf,
    /// No rule says it, so the settings of each computer decide.
    Open,
    /// A rule of the project says something else, or something that this reader does not know.
    Other,
}

/// What the attribute files say about one path. As in Git the last rule wins, each for its attribute.
#[derive(Default)]
struct Rules {
    unchanged: bool,
    eol: Option<String>,
    unknown: bool,
}

impl Rules {
    fn read(&mut self, bytes: &[u8], path: &[&str]) {
        for line in String::from_utf8_lossy(bytes).lines() {
            let mut words = line.split_ascii_whitespace();
            let Some(pattern) = words.next().filter(|word| !word.starts_with('#')) else {
                continue;
            };
            let says = |word: &str| {
                let name = word.trim_start_matches(['-', '!']);
                ["text", "eol", "crlf", "binary"].contains(&name.split('=').next().unwrap_or(name))
            };
            if pattern.starts_with("[attr]") {
                self.unknown |= words.any(says);
                continue;
            }
            if !applies(pattern, path) {
                continue;
            }
            for word in words.filter(|word| says(word)) {
                match word {
                    "text" | "text=auto" | "crlf" | "!text" | "!crlf" => self.unchanged = false,
                    "-text" | "-crlf" | "binary" => self.unchanged = true,
                    "crlf=input" => self.eol = Some("lf".into()),
                    "!eol" => self.eol = None,
                    word => match word.strip_prefix("eol=") {
                        Some(eol) => self.eol = Some(eol.into()),
                        None => self.unknown = true,
                    },
                }
            }
        }
    }

    fn line_ends(&self) -> LineEnds {
        match (self.unknown, self.unchanged, self.eol.as_deref()) {
            (true, ..) => LineEnds::Other,
            (_, true, _) | (_, _, Some("lf")) => LineEnds::Lf,
            (_, _, None) => LineEnds::Open,
            _ => LineEnds::Other,
        }
    }
}

/// A pattern without `/` names a file in any folder; else each part of it stands for one folder.
fn applies(pattern: &str, path: &[&str]) -> bool {
    let pattern = pattern.trim_matches('"');
    if !pattern.contains('/') {
        return (path.last()).is_some_and(|name| matches(pattern, name).unwrap_or(false));
    }
    let parts: Vec<_> = pattern.trim_start_matches('/').split('/').collect();
    parts_apply(&parts, path)
}

fn parts_apply(pattern: &[&str], path: &[&str]) -> bool {
    match (pattern, path) {
        ([], []) => true,
        (["**", rest @ ..], _) => {
            parts_apply(rest, path)
                || matches!(path, [_, below @ ..] if parts_apply(pattern, below))
        }
        ([part, rest @ ..], [name, below @ ..]) => {
            matches(part, name).unwrap_or(false) && parts_apply(rest, below)
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    const CURRENT: &[u8] =
        include_bytes!("../../../../recipes/project-agent-kit/central/scripts/mir.sh");
    const EARLIER: &[u8] = include_bytes!("../../tests/fixtures/kit-record/account-wrapper-1.sh");

    #[test]
    fn the_release_names_the_present_texts() {
        let on = |system: &'static str| move |copy: &Copy| copy.systems.iter().any(|s| s == system);
        for system in ["linux", "macos"] {
            assert!(listed(CURRENT, on(system)) && listed(EARLIER, on(system)));
        }
        assert!(listed(CURRENT, on(WINDOWS)) && !listed(EARLIER, on(WINDOWS)));
        let crlf = String::from_utf8_lossy(CURRENT).replace('\n', "\r\n");
        assert!(is_account(crlf.as_bytes(), true) && !is_account(crlf.as_bytes(), false));
        let doubled = crlf.replace('\r', "\r\r");
        assert!(!is_account(doubled.as_bytes(), true));
    }

    #[test]
    fn the_last_rule_for_the_path_says_the_line_ends() {
        use LineEnds::{Lf, Open, Other};
        for (file, found) in [
            ("", Open),
            ("# scripts/mir.sh eol=crlf\n", Open),
            ("* text=auto\n", Open),
            ("*.sh text\n", Open),
            ("*.sh diff=bash\n", Open),
            ("*.py eol=crlf\nother/mir.sh eol=crlf\n", Open),
            ("* text=auto eol=lf\n", Lf),
            ("* -text\n", Lf),
            ("*.sh binary\n", Lf),
            ("/scripts/*.sh eol=lf\r\n", Lf),
            ("scripts/** eol=lf\n", Lf),
            ("**/mir.sh eol=lf\n", Lf),
            ("* eol=crlf\nscripts/mir.sh text eol=lf\n", Lf),
            ("scripts/mir.sh eol=lf\n* eol=crlf\n", Other),
            ("*.sh eol=crlf\n", Other),
            ("*.sh eol=native\n", Other),
            ("*.sh -eol\n", Other),
            ("[attr]shell eol=crlf\n*.sh shell\n", Other),
            ("[attr]shell diff=bash\n*.sh shell\n", Open),
        ] {
            let mut rules = Rules::default();
            rules.read(file.as_bytes(), &["scripts", "mir.sh"]);
            assert_eq!(rules.line_ends(), found, "{file:?}");
        }
        // The file in the nearer folder has the last word.
        let mut rules = Rules::default();
        rules.read(b"*.sh eol=lf\n", &["scripts", "mir.sh"]);
        rules.read(b"mir.sh eol=crlf\n", &["mir.sh"]);
        assert_eq!(rules.line_ends(), Other);
    }
}
