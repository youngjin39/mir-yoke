//! Frozen W1 isolation, setup and full-effect comparison, without an interpreter.
#[path = "executable.rs"]
pub mod executable;
#[path = "umask.rs"]
mod umask;
use regex::Regex;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
    process::{Command, Stdio},
};

pub fn decode(value: &Value) -> Vec<u8> {
    let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let (mut accumulator, mut bits) = (0u32, 0);
    let mut output = Vec::new();
    for byte in value.as_str().unwrap().bytes().take_while(|b| *b != b'=') {
        accumulator = (accumulator << 6) | alphabet.iter().position(|b| *b == byte).unwrap() as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            output.push((accumulator >> bits) as u8);
        }
    }
    output
}
fn encode(bytes: &[u8]) -> String {
    let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().fold(0u32, |n, b| (n << 8) | u32::from(*b)) << (8 * (3 - chunk.len()));
        for i in 0..4 {
            out.push(if i > chunk.len() {
                '='
            } else {
                alphabet[((n >> (18 - i * 6)) & 63) as usize] as char
            });
        }
    }
    out
}
fn substitute(mut data: Vec<u8>, from: &str, to: &str) -> Vec<u8> {
    let mut pos = 0;
    while pos + from.len() <= data.len() {
        if data[pos..].starts_with(from.as_bytes()) {
            data.splice(pos..pos + from.len(), to.bytes());
            pos += to.len();
        } else {
            pos += 1;
        }
    }
    data
}
fn repo() -> &'static str {
    concat!(env!("CARGO_MANIFEST_DIR"), "/../..")
}
pub fn transform(mut data: Vec<u8>, root: &Path, expand: bool) -> Vec<u8> {
    for (token, path) in [
        ("@TMP@", root.to_str().unwrap()),
        ("@REPO@", repo()),
        ("@PYTHON@", "/fixture-python"),
    ] {
        let (from, to) = if expand { (token, path) } else { (path, token) };
        data = substitute(data, from, to);
    }
    data
}
pub fn prepare(root: &Path) -> Command {
    for name in ["project", "home", "tmp", "tools"] {
        fs::create_dir_all(root.join(name)).unwrap();
    }
    let git = root.join("tools/git");
    executable::write(&git, "#!/bin/sh\nexit 1\n").unwrap();
    fs::set_permissions(git, fs::Permissions::from_mode(0o755)).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_project-hooks"));
    command
        .env_clear()
        .env("PATH", root.join("tools"))
        .env("HOME", root.join("home"))
        .env("TMPDIR", root.join("tmp"))
        .env("LC_ALL", "C")
        .env("TZ", "UTC")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("CLAUDE_PROJECT_DIR", root.join("project"))
        .env("MIR_NATIVE_HOOKS", "0")
        .current_dir(root.join("project"));
    command
}
pub fn install(files: &Value, root: &Path) {
    for (name, entry) in files.as_object().unwrap() {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        if let Some(target) = entry.get("symlink") {
            symlink(
                String::from_utf8(transform(
                    target.as_str().unwrap().as_bytes().to_vec(),
                    root,
                    true,
                ))
                .unwrap(),
                path,
            )
            .unwrap();
        } else {
            let mode = entry["mode"].as_u64().unwrap() as u32;
            if entry.get("directory").is_some() {
                fs::create_dir_all(&path).unwrap();
            } else {
                let bytes = transform(decode(&entry["base64"]), root, true);
                if mode & 0o111 != 0 {
                    executable::write(&path, bytes).unwrap();
                } else {
                    fs::write(&path, bytes).unwrap();
                }
            }
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        }
    }
}
pub fn snapshot(root: &Path) -> BTreeMap<String, Value> {
    fn visit(path: &Path, root: &Path, out: &mut BTreeMap<String, Value>) {
        for entry in fs::read_dir(path).unwrap() {
            let path = entry.unwrap().path();
            let meta = fs::symlink_metadata(&path).unwrap();
            let mode = meta.permissions().mode() & 0o7777;
            let value = if meta.is_symlink() {
                json!({"symlink": String::from_utf8(transform(fs::read_link(&path).unwrap().to_str().unwrap().as_bytes().to_vec(), root, false)).unwrap()})
            } else if meta.is_dir() {
                visit(&path, root, out);
                json!({"directory":true,"mode":mode})
            } else {
                json!({"base64":encode(&transform(fs::read(&path).unwrap(), root, false)),"mode":mode})
            };
            out.insert(
                path.strip_prefix(root).unwrap().to_str().unwrap().into(),
                value,
            );
        }
    }
    let mut out = BTreeMap::new();
    visit(root, root, &mut out);
    out
}
fn stable(name: &str, mut entry: Value) -> Value {
    if name.ends_with("hook-invocations.jsonl") {
        let raw = decode(&entry["base64"]);
        let timestamp = Regex::new(r"^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$").unwrap();
        let mut output = String::new();
        for line in std::str::from_utf8(&raw).unwrap().lines() {
            let row: Value = serde_json::from_str(line).unwrap();
            assert!(timestamp.is_match(row["ts"].as_str().unwrap()));
            assert!(row["duration_ms"].as_u64().is_some());
            assert_eq!(row.as_object().unwrap().len(), 5);
            output.push_str(&format!("{{\"ts\":\"@UTC@\",\"kind\":{},\"name\":{},\"exit_code\":{},\"duration_ms\":\"@DURATION_MS@\"}}\n", row["kind"], row["name"], row["exit_code"]));
        }
        entry["base64"] = encode(output.as_bytes()).into();
    }
    entry
}
/// Five wordings that the native programs changed since 2026-12-25: the first text of each
/// pair is that of the frozen shell records, the second the native one. All other bytes of a record stay the reference.
const WORDING: [[&str; 2]; 5] = [
    [
        "- Git status unavailable.",
        "- Not recorded here, because the next command changes it: `git status --short`, `git log -3 --oneline`.",
    ],
    [
        "- No active plan cursor.",
        "- No `tasks/plan.md` here; the instructions of the project name the current work.",
    ],
    [
        "\n[mir] recovery context truncated at 8192 bytes\n",
        CONTEXT_CUT,
    ],
    [
        "canonical_source: tasks/handoffs/session-handoff-LATEST.md\n\n",
        "canonical_source: tasks/handoffs/session-handoff-LATEST.md\nThis file can be older than the summary above. Where they differ, check the repository.\n\n",
    ],
    [
        "# Session Handoff \u{2014} Current\n\n## Completed Work\n- Add only completed outcomes useful to the next session.\n\n## Decisions\n- Add only durable decisions needed by the next session.\n\n## Unresolved Issues\n- Add only unresolved work or blockers.\n\n## Next Actions\n- Add only the next actions needed to resume.\n\n## Modified Files\n- Add only files or groups needed to understand the handoff.\n\n## Verification Results\n- Add the checks run and their observed results.\n\n## Key Risks\n- Add only risks that remain relevant to the next session.\n",
        "# Session Handoff \u{2014} Current\n\nThis file was missing when the context was compacted. If Git has an earlier version, restore that one (`git log -- tasks/handoffs/session-handoff-LATEST.md`); otherwise fill this form in and delete this line.\n\n## User Intent\n- (nothing recorded)\n\n## Completed Work\n- (nothing recorded)\n\n## Decisions\n- (nothing recorded)\n\n## Unresolved Issues\n- (nothing recorded)\n\n## Next Actions\n- (nothing recorded)\n\n## Modified Files\n- (nothing recorded)\n\n## Verification Results\n- (nothing recorded)\n\n## Key Risks\n- (nothing recorded)\n",
    ],
];
const CONTEXT_LIMIT: usize = 8192;
const CONTEXT_CUT: &str = "\n[mir] recovery context truncated at 8192 bytes: read the rest in the canonical source above, then keep that file below 8000\n";

fn native_wording(encoded: &Value) -> Value {
    let Ok(mut text) = String::from_utf8(decode(encoded)) else {
        return encoded.clone();
    };
    for [shell, native] in WORDING {
        text = text.replace(shell, native);
    }
    // The block keeps its limit, so a longer header leaves less room for a cut body.
    if text.len() > CONTEXT_LIMIT
        && let Some(cut) = text.find(CONTEXT_CUT)
    {
        let mut end = cut - (text.len() - CONTEXT_LIMIT);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.replace_range(end..cut, "");
    }
    encode(text.as_bytes()).into()
}

fn native_expected(record: &Value) -> Value {
    let mut expected = record.clone();
    expected["stdout"] = native_wording(&expected["stdout"]);
    // The console names the failure without a Python traceback, and its log keeps it as one.
    let refresh_failed = decode(&record["stdout"]).starts_with(b"[PreCompact] ERROR");
    if refresh_failed {
        let stderr = String::from_utf8(decode(&record["stderr"])).unwrap();
        let (_, reason) = stderr.split_once("ValueError: ").unwrap();
        expected["stderr"] = encode(format!("[PreCompact] {reason}").as_bytes()).into();
        let log = &mut expected["delta"][".mir/runtime/hook-invocations.jsonl"]["base64"];
        let line = String::from_utf8(decode(log)).unwrap();
        *log = encode(
            line.replace("\"exit_code\":0", "\"exit_code\":1")
                .as_bytes(),
        )
        .into();
    }
    for entry in expected["delta"].as_object_mut().unwrap().values_mut() {
        if entry.get("base64").is_some() {
            entry["base64"] = native_wording(&entry["base64"]);
        }
    }
    expected
}

pub fn replay(family: &str, count: usize) {
    let records: Vec<Value> =
        serde_json::from_str(include_str!("../fixtures/w1/records.json")).unwrap();
    let mut seen = 0;
    for record in records.iter().filter(|r| r["family"] == family) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut command = prepare(root);
        install(&record["setup"], root);
        for (key, value) in record["env"].as_object().unwrap() {
            command.env(
                key,
                String::from_utf8(transform(
                    value.as_str().unwrap().as_bytes().to_vec(),
                    root,
                    true,
                ))
                .unwrap(),
            );
        }
        let before = snapshot(&root.join("project"));
        let subcommand = family.rsplit('/').next().unwrap().trim_end_matches(".sh");
        if subcommand == "invocation_log" {
            command.args([
                "invocation-log",
                "fixture",
                record["case"].as_str().unwrap(),
            ]);
        } else {
            command.arg(subcommand);
        }
        // Freeze input in the same pipe before an early-exiting child can close it.
        // These frozen inputs fit within one pipe buffer on Linux and macOS.
        let input = decode(&record["stdin"]);
        assert!(input.len() <= 4096, "frozen stdin exceeds one pipe buffer");
        let (reader, mut writer) = std::io::pipe().unwrap();
        writer.write_all(&input).unwrap();
        drop(writer);
        let child = command
            .stdin(reader)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let result = child.wait_with_output().unwrap();
        let after = snapshot(&root.join("project"));
        let delta: BTreeMap<_, _> = after
            .iter()
            .filter(|(name, value)| before.get(*name) != Some(*value))
            .map(|(name, value)| (name.clone(), stable(name, value.clone())))
            .collect();
        let deleted: Vec<_> = before
            .keys()
            .filter(|name| !after.contains_key(*name))
            .collect();
        let observed = json!({"exit":result.status.code(),"stdout":encode(&transform(result.stdout,root,false)),"stderr":encode(&transform(result.stderr,root,false)),"delta":delta,"deleted":deleted});
        assert_eq!(
            observed,
            native_expected(&record["expected"]),
            "{}",
            record["id"]
        );
        seen += 1;
    }
    assert_eq!(seen, count, "{family}");
    println!("{family}: {seen} full-effect records");
}
