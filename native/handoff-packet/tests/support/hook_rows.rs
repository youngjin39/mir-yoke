//! Replays frozen hook calls. A case file holds `records` (a name with its calls) and
//! `blobs`, the contents that a call names by digest. One row is one call: the program, the
//! folder that it finds, the event on stdin, the exact answer and the folder afterwards.
//! `@TMP@` stands for that folder, `@PYTHON@` for the interpreter of the repository runner.
//! The runner is the captured `scripts/mir_ontology.py`, which prints invented pins. The program
//! reads its pins itself now, so a row with a runner is answered in this process by the same
//! library function, and `runner` stands where the program looks.
use handoff_packet::{handoff_hook, supply::plain};
use regex::Regex;
use serde_json::Value;
use std::{
    collections::BTreeSet,
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::LazyLock,
};

#[path = "python.rs"]
mod python;

pub const RUNNER: &str = "scripts/mir_ontology.py";

/// The interpreter of the captured runners, by its own name.
pub static PYTHON: LazyLock<String> =
    LazyLock::new(|| python::python().to_str().unwrap().to_owned());

pub struct Row {
    /// The record's name and the number of the call in it.
    pub id: String,
    pub call: Value,
}

/// What a program answered.
pub struct Answer {
    pub status: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// The pins that the captured runner of `root` prints, as the hook once asked for them.
// Each integration test includes only the helpers it needs.
#[allow(dead_code)]
pub fn runner(root: &Path, paths: &[String], home: &Path) -> Option<String> {
    let output = program(PYTHON.as_str())
        .arg(root.join(RUNNER))
        .args(["mapping", "--handoff"])
        .args(paths)
        .env("HOME", home)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .current_dir(root)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n");
    output.status.success().then(|| text.replace('\r', "\n"))
}

/// The answer of the hook to one event when its pins come from `runner`.
#[allow(dead_code)]
pub fn in_process(input: &[u8], home: &Path) -> Answer {
    let answer = handoff_hook::answer(input, &|root, paths, _| runner(root, paths, home)).unwrap();
    Answer {
        status: Some(answer.status),
        stdout: answer.stdout.into_bytes(),
        stderr: answer.stderr.into_bytes(),
    }
}

pub struct Cases {
    pub rows: Vec<Row>,
    blobs: Value,
}

impl Cases {
    pub fn read(text: &str) -> Self {
        let mut file: Value = serde_json::from_str(text).unwrap();
        let mut rows = Vec::new();
        for (name, calls) in file["records"].as_object().unwrap() {
            for (index, call) in calls.as_array().unwrap().iter().enumerate() {
                rows.push(Row {
                    id: format!("{name}#{index}"),
                    call: call.clone(),
                });
            }
        }
        Self {
            rows,
            blobs: file["blobs"].take(),
        }
    }

    pub fn row(&self, id: &str) -> &Row {
        self.rows
            .iter()
            .find(|row| row.id == id)
            .unwrap_or_else(|| panic!("no row {id}"))
    }

    /// The captured bytes, before any placeholder is replaced.
    pub fn bytes(&self, blob: &Value) -> Vec<u8> {
        let blob = blob["blob"].as_str().map_or(blob, |key| &self.blobs[key]);
        match blob["text"].as_str() {
            Some(text) => text.as_bytes().to_vec(),
            None => inflate(blob["zlib_base64"].as_str().unwrap()),
        }
    }

    pub fn expand(&self, blob: &Value, kind: Kind, root: &str) -> Vec<u8> {
        expand(self.bytes(blob), kind, root)
    }

    /// The program that answers a record: its command names the handler that was captured.
    // Each integration test includes only the helpers it needs.
    #[allow(dead_code)]
    pub fn program(&self, row: &Row) -> &'static str {
        let command = row.call["argv"].as_array().unwrap();
        let names = |handler: &str| {
            let mut words = command.iter().map(|word| self.bytes(word));
            words.any(|word| String::from_utf8_lossy(&word).contains(handler))
        };
        match (names("runtime_continuity.py"), names("handoff_packet.py")) {
            (true, false) => "runtime-continuity",
            (false, true) => "handoff-packet",
            _ => panic!("{}: which program?", row.id),
        }
    }

    /// Runs one row and says what differs; `command` starts the program in the row's folder.
    pub fn replay(&self, row: &Row, command: impl FnOnce(&Path) -> Command) -> Result<(), String> {
        self.play(row, |folder, input| {
            let output = run(command(folder).env("HOME", folder), input);
            Answer {
                status: output.status.code(),
                stdout: output.stdout,
                stderr: output.stderr,
            }
        })
    }

    /// Runs one row with whatever `answer` does in its folder.
    pub fn play(
        &self,
        row: &Row,
        answer: impl FnOnce(&Path, &[u8]) -> Answer,
    ) -> Result<(), String> {
        let folder = tempfile::tempdir().unwrap();
        let folder = plain(folder.path().canonicalize().unwrap());
        let root = folder.to_str().unwrap();
        let call = &row.call;
        for (name, entry) in call["setup"].as_object().unwrap() {
            if let Err(error) = self.install(&folder.join(name), name, entry, root) {
                // Windows runners without Developer Mode may not grant the right to link.
                if cfg!(windows) && error.raw_os_error() == Some(1314) {
                    eprintln!("skipping {}: no right to link", row.id);
                    return Ok(());
                }
                return Err(format!("{}\n{name}: {error}", row.id));
            }
        }
        let output = answer(&folder, &self.expand(&call["input"], Kind::Json, root));
        let mut wrong = Vec::new();
        for (stream, got) in [("stdout", &output.stdout), ("stderr", &output.stderr)] {
            let want = self.today(&call[stream], root);
            if *got != want {
                wrong.push(format!("{stream}: {}\n want {}", show(got), show(&want)));
            }
        }
        if output.status.map(i64::from) != call["returncode"].as_i64() {
            wrong.push(format!("status: {:?}", output.status));
        }
        self.compare_folder(&folder, &call["after"], &mut wrong);
        if wrong.is_empty() {
            return Ok(());
        }
        Err(format!("{}\n{}", row.id, wrong.join("\n")))
    }

    /// A captured stream as the programs write it today: the session line got two more sentences
    /// and no longer asks for a check again whose evidence still holds, and a line on the intent of
    /// the user stands before it.
    fn today(&self, stream: &Value, root: &str) -> Vec<u8> {
        const FIRST: &[u8] = b"Work from what the owner means. When a request can lead to different work, say how you read it, and ask only what changes the work and is costly to get wrong; do a clear request without a question. Keep the owner's words in the cursor document when you may write, add nothing unasked without saying so, and hold the result against the words before you report it. After \"that is not what I meant\" start from the purpose again, not from your last version. Method: mir-core:clarify-intent.\n";
        const LAST: &[u8] = b" Handoffs: see ontology Handoff.\n";
        const REPORT: &[u8] = b" A Mir tool, hook or instruction that fails or misleads: mir problem --about <tool> \"<one sentence>\".\n";
        let bytes = self.expand(stream, Kind::Json, root);
        let Some(line) = bytes.strip_suffix(LAST) else {
            return bytes;
        };
        let line = String::from_utf8_lossy(line).replacen(
            "evidence checked now",
            "evidence that still covers the final state",
            1,
        );
        let line = line.replacen(
            "and the open cells. Method",
            "and the open cells. This is for work that changes files or state, not for a conversation. Method",
            1,
        );
        [FIRST, line.as_bytes(), LAST.trim_ascii_end(), REPORT].concat()
    }

    fn install(&self, at: &Path, name: &str, entry: &Value, root: &str) -> std::io::Result<()> {
        fs::create_dir_all(at.parent().unwrap())?;
        if entry.get("directory").is_some() {
            fs::create_dir_all(at)
        } else if let Some(target) = entry["symlink"].as_str() {
            link(&target.replace("@TMP@", root), at)
        } else {
            fs::write(at, self.expand(entry, Kind::of(name), root))
        }
    }

    fn compare_folder(&self, folder: &Path, after: &Value, wrong: &mut Vec<String>) {
        let after = after.as_object().unwrap();
        let mut found = BTreeSet::new();
        names(folder, folder, &mut found);
        let want: BTreeSet<String> = after.keys().cloned().collect();
        if found != want {
            let changed: Vec<_> = found.symmetric_difference(&want).collect();
            wrong.push(format!("the folder changed: {changed:?}"));
        }
        let root = folder.to_str().unwrap();
        for (name, entry) in after.iter().filter(|(name, _)| found.contains(*name)) {
            let at = folder.join(name);
            let same = if entry.get("directory").is_some() {
                at.is_dir()
            } else if let Some(target) = entry["symlink"].as_str() {
                let target = target.replace("@TMP@", root);
                fs::read_link(&at).is_ok_and(|to| plain(to) == Path::new(&target))
            } else {
                fs::read(&at).unwrap() == self.expand(entry, Kind::of(name), root)
            };
            if !same {
                wrong.push(format!("{name} changed"));
            }
        }
    }
}

/// Starts a program with nothing of the caller's environment but what Windows needs.
pub fn program(path: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut command = Command::new(path);
    command.env_clear().env("PATH", "").env("PYTHONUTF8", "1");
    for name in ["SYSTEMROOT", "WINDIR", "TEMP", "TMP", "TMPDIR"] {
        command.envs(std::env::var_os(name).map(|value| (name, value)));
    }
    command.current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."));
    command
}

pub fn run(command: &mut Command, input: &[u8]) -> Output {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // A program that needs no input may end before it is written.
    if let Err(error) = child.stdin.take().unwrap().write_all(input) {
        assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe, "{error}");
    }
    child.wait_with_output().unwrap()
}

fn names(root: &Path, at: &Path, into: &mut BTreeSet<String>) {
    for entry in fs::read_dir(at).unwrap() {
        let path = entry.unwrap().path();
        let name: PathBuf = path.strip_prefix(root).unwrap().to_owned();
        into.insert(name.to_str().unwrap().replace('\\', "/"));
        if path.symlink_metadata().unwrap().is_dir() {
            names(root, &path, into);
        }
    }
}

pub fn link(target: &str, at: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    return std::os::unix::fs::symlink(target, at);
    #[cfg(windows)]
    return std::os::windows::fs::symlink_file(target, at);
}

fn show(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let short: String = text.chars().take(1500).collect();
    format!("{short:?} ({} bytes)", bytes.len())
}

/// Contents of a megabyte are stored compressed; the interpreter of the runner opens them.
fn inflate(packed: &str) -> Vec<u8> {
    let code = "import base64, sys, zlib; \
                sys.stdout.buffer.write(zlib.decompress(base64.b64decode(sys.stdin.read())))";
    let output = run(
        Command::new(PYTHON.as_str()).args(["-c", code]),
        packed.as_bytes(),
    );
    assert!(output.status.success(), "{output:?}");
    output.stdout
}

/// How a file spells a path: a Windows path needs one escape for each string around it.
#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Json,
    Python,
    Plain,
}

impl Kind {
    fn of(name: &str) -> Self {
        match name.rsplit('.').next() {
            Some("py") => Self::Python,
            Some("json" | "jsonl") => Self::Json,
            _ => Self::Plain,
        }
    }
}

/// Puts the real paths in. Only the inserted text gets the escapes of the strings around it;
/// every captured byte stays.
pub fn expand(bytes: Vec<u8>, kind: Kind, root: &str) -> Vec<u8> {
    let mut text = match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) => return error.into_bytes(),
    };
    for token in ["@TMP@", "@PYTHON@"] {
        let mut from = 0;
        while let Some(found) = text[from..].find(token) {
            let value = if token == "@TMP@" { root } else { &PYTHON };
            let at = from + found;
            let value = escaped(&text, at, token, value, kind);
            text.replace_range(at..at + token.len(), &value);
            from = at + value.len();
        }
    }
    text.into_bytes()
}

/// `value` as the string literal at `at` spells it, and the literals inside that one.
fn escaped(text: &str, at: usize, token: &str, value: &str, kind: Kind) -> String {
    static JSON: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#""(?:\\.|[^"\\])*""#).unwrap());
    static PYTHON: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"'(?:\\.|[^'\\])*'|"(?:\\.|[^"\\])*""#).unwrap());
    let strings: &Regex = match kind {
        Kind::Plain => return value.to_owned(),
        Kind::Json => &JSON,
        Kind::Python => &PYTHON,
    };
    if !value.contains(['\\', '"', '\'']) {
        return value.to_owned();
    }
    let Some(literal) = strings.find_iter(text).find(|m| m.range().contains(&at)) else {
        return value.to_owned();
    };
    let literal = literal.as_str();
    let inner = match kind {
        Kind::Python => Some(python_text(&literal[1..literal.len() - 1])),
        _ => serde_json::from_str::<String>(literal).ok(),
    };
    let Some(inner) = inner else {
        return value.to_owned();
    };
    let value = escaped(&inner, inner.find(token).unwrap(), token, value, kind);
    if kind == Kind::Python {
        let quote = &literal[..1];
        return value
            .replace('\\', r"\\")
            .replace(quote, &format!("\\{quote}"));
    }
    let quoted = serde_json::to_string(&value).unwrap();
    quoted[1..quoted.len() - 1].to_owned()
}

/// The text of a Python literal, as far as the captured helpers need it.
fn python_text(inner: &str) -> String {
    let mut out = String::new();
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        out.push(match c {
            '\\' => match chars.next() {
                Some('n') => '\n',
                Some('r') => '\r',
                Some('t') => '\t',
                Some(other) => other,
                None => c,
            },
            _ => c,
        });
    }
    out
}
