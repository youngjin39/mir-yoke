use handoff_packet::posix_ere::compile;
use regex::Regex;
use serde::Deserialize;
use std::{collections::BTreeSet, fs, path::Path};

const SHELL: &str = ".claude/hooks/pre-tool-use.sh";
const NATIVE: &str = "native/handoff-packet/src/pre_tool_use.rs";
const DENY_LIST: &str = ".ai-harness/deny-list.yaml";

#[derive(Deserialize)]
struct Fixture {
    boundary: Vec<Semantics>,
    escapes: Vec<Semantics>,
    inventory: Vec<Inventory>,
    semantics: Vec<Semantics>,
    unsupported: Vec<Refusal>,
}

#[derive(Deserialize)]
struct Inventory {
    source: String,
    pattern: String,
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Semantics {
    name: String,
    pattern: String,
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Refusal {
    pattern: String,
    reason: String,
    subject: Subject,
}

#[derive(Deserialize)]
struct Case {
    #[serde(flatten)]
    subject: Subject,
    matches: bool,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Subject {
    Text { text: String },
    Hex { hex: String },
    Repeat { repeat: Repetition },
}

#[derive(Deserialize)]
struct Repetition {
    count: usize,
    text: String,
}

impl Subject {
    fn bytes(&self) -> Vec<u8> {
        match self {
            Self::Text { text } => {
                assert!(text.bytes().all(|byte| (b' '..=b'~').contains(&byte)));
                text.as_bytes().to_vec()
            }
            Self::Hex { hex } => {
                assert!(hex.is_ascii() && hex.len().is_multiple_of(2));
                (0..hex.len())
                    .step_by(2)
                    .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
                    .collect()
            }
            Self::Repeat { repeat } => {
                assert!(
                    repeat
                        .text
                        .bytes()
                        .all(|byte| (b' '..=b'~').contains(&byte))
                );
                repeat.text.as_bytes().repeat(repeat.count)
            }
        }
    }
}

fn fixture() -> Fixture {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/posix-ere/cases.json");
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

fn assert_cases(label: &str, pattern: &str, cases: &[Case]) {
    let matcher = compile(pattern).unwrap_or_else(|err| panic!("{label}: {pattern:?}: {err}"));
    for (i, case) in cases.iter().enumerate() {
        assert_eq!(
            matcher.matches(&case.subject.bytes()),
            case.matches,
            "{label}: {pattern:?}, subject {i}"
        );
    }
}

#[test]
fn inventory_patterns_compile_and_match() {
    for entry in fixture().inventory {
        assert!(entry.cases.iter().any(|case| case.matches));
        assert!(entry.cases.iter().any(|case| !case.matches));
        assert_cases(&entry.source, &entry.pattern, &entry.cases);
    }
}

#[test]
fn semantics_match_frozen_answers() {
    for entry in fixture().semantics {
        assert_cases(&entry.name, &entry.pattern, &entry.cases);
    }
}

#[test]
fn escapes_match_frozen_answers() {
    for entry in fixture().escapes {
        assert_cases(&entry.name, &entry.pattern, &entry.cases);
    }
}

#[test]
fn boundary_matches_frozen_answers() {
    for entry in fixture().boundary {
        assert_cases(&entry.name, &entry.pattern, &entry.cases);
    }
}

#[test]
fn unsupported_patterns_are_refused() {
    for entry in fixture().unsupported {
        let subject = entry.subject.bytes();
        let reason = match compile(&entry.pattern) {
            Err(reason) => reason,
            Ok(matcher) => panic!(
                "{:?} compiled for subject {subject:?} (match={})",
                entry.pattern,
                matcher.matches(&subject)
            ),
        };
        assert_eq!(format!("{reason:?}"), entry.reason, "{:?}", entry.pattern);
    }
}

#[cfg(unix)]
#[test]
fn live_grep_agrees_with_frozen_answers() {
    use std::{
        io::{ErrorKind, Write},
        process::{Command, Stdio},
    };

    let Fixture {
        boundary,
        escapes,
        inventory,
        semantics,
        ..
    } = fixture();
    let groups = inventory
        .iter()
        .map(|entry| (&entry.source, &entry.pattern, &entry.cases))
        .chain(
            semantics
                .iter()
                .chain(&escapes)
                .chain(&boundary)
                .map(|entry| (&entry.name, &entry.pattern, &entry.cases)),
        );
    for (label, pattern, cases) in groups {
        for (i, case) in cases.iter().enumerate() {
            let mut child = match Command::new("grep")
                .env("LC_ALL", "C")
                .args(["-qE", pattern])
                .stdin(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
            {
                Ok(child) => child,
                Err(err) if err.kind() == ErrorKind::NotFound => {
                    assert_ne!(
                        std::env::var("MIR_REQUIRE_GREP_LANE").as_deref(),
                        Ok("1"),
                        "grep is required by MIR_REQUIRE_GREP_LANE=1"
                    );
                    println!("grep is missing; skipping the live POSIX ERE lane");
                    return;
                }
                Err(err) => panic!("cannot start grep: {err}"),
            };
            if let Err(err) = child.stdin.take().unwrap().write_all(&case.subject.bytes()) {
                assert_eq!(err.kind(), ErrorKind::BrokenPipe);
            }
            let output = child.wait_with_output().unwrap();
            assert_eq!(
                output.status.code(),
                Some(i32::from(!case.matches)),
                "{label}: {pattern:?}, subject {i}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }
}

fn shell_patterns(source: &str) -> Vec<String> {
    let prefix = Regex::new(r"(?m)^\s*_mir_push_args='([^'\n]*)'").unwrap();
    let prefix = &prefix.captures(source).unwrap()[1];
    let calls =
        Regex::new(r"\bsafety_pattern_matches[ \t]+|\bgrep(?:[ \t]+--?[A-Za-z][A-Za-z-]*)+[ \t]+")
            .unwrap();
    let subject = Regex::new(r#"^"[^"\n]*"[ \t]+"#).unwrap();
    let argument = Regex::new(r#"^(?:'([^'\n]*)'|"((?:\\.|[^"\\\n])*)")"#).unwrap();
    let quoting = Regex::new(r#"\\([$"\\\x60])"#).unwrap();
    let shell_expansions = Regex::new(r#"\\.|[$\x60]"#).unwrap();
    let mut patterns = Vec::new();
    for call in calls.find_iter(source) {
        let mut args = &source[call.end()..];
        if call.as_str().starts_with("safety_pattern_matches") {
            let operand = subject
                .find(args)
                .unwrap_or_else(|| panic!("unrecognized shell subject: {args:?}"));
            args = &args[operand.end()..];
        } else if !call.as_str().split_ascii_whitespace().skip(1).any(|flag| {
            flag == "--extended-regexp" || (!flag.starts_with("--") && flag.contains('E'))
        }) {
            continue;
        }
        let fields = argument
            .captures(args)
            .unwrap_or_else(|| panic!("unrecognized shell pattern: {args:?}"));
        if let Some(literal) = fields.get(1) {
            patterns.push(literal.as_str().to_owned());
        } else {
            match &fields[2] {
                "$2" | "$regex" => (), // Safety helper argument and normalized deny-list row.
                double_quoted => {
                    let (value, expansion) = double_quoted
                        .strip_prefix("${_mir_push_args}")
                        .map_or((double_quoted, ""), |suffix| (suffix, prefix));
                    assert!(
                        shell_expansions
                            .find_iter(value)
                            .all(|m| m.as_str().starts_with('\\')),
                        "unrecognized shell interpolation: {double_quoted:?}"
                    );
                    patterns.push(format!("{expansion}{}", quoting.replace_all(value, "$1")));
                }
            }
        }
    }
    patterns
}

fn native_patterns(source: &str) -> Vec<String> {
    let prefix = Regex::new(r#"let push = r"([^"]*)";"#).unwrap();
    let prefix = &prefix.captures(source).unwrap()[1];
    let calls = Regex::new(r"\b(safety|posix)\s*\(").unwrap();
    let argument = Regex::new(
        r#"(?x) ^\s*(?:&?\w+|"")\s*,\s*
        (?:r"([^"]*)"|&format!\("\{push\}((?:\\"|[^"\\])*)"\)|(pattern|&pattern))\s*[,)]"#,
    )
    .unwrap();
    let loop_rows = Regex::new(r"(?s)for \(reason, pattern, message\) in \[(.*?)\]\s*\{").unwrap();
    let tuple = Regex::new(
        r#"^\s*\(\s*"[a-z0-9-]+"\s*,\s*r"([^"]*)"\s*,\s*"(?:\\.|[^"\\])*"\s*,?\s*\)\s*,?"#,
    )
    .unwrap();
    let mut patterns = Vec::new();
    for call in calls.find_iter(source) {
        if source[..call.start()].ends_with("fn ") {
            continue;
        }
        let args = &source[call.end()..];
        let fields = argument
            .captures(args)
            .unwrap_or_else(|| panic!("unrecognized native pattern: {args:?}"));
        if let Some(literal) = fields.get(1) {
            patterns.push(literal.as_str().to_owned());
        } else if let Some(suffix) = fields.get(2) {
            patterns.push(format!("{prefix}{}", suffix.as_str().replace("\\\"", "\"")));
        } else if call.as_str().starts_with("safety") {
            let rows = loop_rows.captures(source).unwrap();
            let mut rows = &rows[1];
            while !rows.trim().is_empty() {
                let fields = tuple
                    .captures(rows)
                    .unwrap_or_else(|| panic!("unrecognized native pattern tuple: {rows:?}"));
                patterns.push(fields[1].to_owned());
                rows = &rows[fields.get(0).unwrap().end()..];
            }
        } else {
            assert!(
                args.starts_with("subject, pattern)")
                    || args.starts_with("subject, &pattern)")
                    || args.starts_with("\"\", &pattern)"),
                "unrecognized dynamic posix call: {args:?}"
            );
        }
    }
    patterns
}

fn deny_list_patterns(source: &str) -> Vec<String> {
    source
        .lines()
        .filter_map(|line| line.trim_start().strip_prefix("pattern:"))
        .map(|field| {
            let field = field.trim_start();
            let field = field.strip_prefix('"').unwrap_or(field);
            let field = field.strip_suffix('"').unwrap_or(field);
            let field = field.strip_prefix('\'').unwrap_or(field);
            let field = field.strip_suffix('\'').unwrap_or(field);
            field.replace("\\\\", "\\")
        })
        .collect()
}

#[test]
fn inventory_is_complete() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let read = |path| fs::read_to_string(root.join(path)).unwrap();
    let expected: BTreeSet<_> = [
        (SHELL, shell_patterns(&read(SHELL))),
        (NATIVE, native_patterns(&read(NATIVE))),
        (DENY_LIST, deny_list_patterns(&read(DENY_LIST))),
    ]
    .into_iter()
    .flat_map(|(path, patterns)| {
        patterns
            .into_iter()
            .map(move |pattern| (path.to_owned(), pattern))
    })
    .collect();
    let inventory = fixture().inventory;
    let actual: BTreeSet<_> = inventory
        .iter()
        .map(|entry| (entry.source.clone(), entry.pattern.clone()))
        .collect();
    assert_eq!(inventory.len(), actual.len(), "duplicate inventory entry");
    let missing: Vec<_> = expected.difference(&actual).collect();
    assert!(missing.is_empty(), "missing source patterns: {missing:?}");
    let stale: Vec<_> = actual.difference(&expected).collect();
    assert!(stale.is_empty(), "stale inventory entries: {stale:?}");
}
