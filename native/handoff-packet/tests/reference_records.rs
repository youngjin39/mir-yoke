//! Replay the frozen records of four former providers: the runtime manifest and its arguments,
//! the managed-interpreter launcher's start-up admission, and the native artifact installer.
#![cfg(unix)]

#[path = "../src/digest.rs"]
mod digest;
#[path = "support/executable.rs"]
mod executable;
#[path = "../src/runtime_manifest_args.rs"]
mod parser;
#[path = "support/umask.rs"]
mod umask;

use handoff_packet::python_json::{self, Text, Value as PythonValue};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fs,
    os::unix::{
        ffi::OsStringExt,
        fs::{PermissionsExt, symlink},
    },
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

/// The provider that wrote every record below; `scripts/ci_preflight.py` proves it reachable.
const SOURCE_REVISION: &str = "4343aba88e811f14f6147a9a9b818b6fb346bec8";

fn report(records: usize, failures: &[String]) {
    assert!(
        failures.is_empty(),
        "{} of {records} records from {SOURCE_REVISION} differ:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// The records hold physical paths, and a temporary folder may stand behind a link.
fn scratch() -> tempfile::TempDir {
    tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap()
}

fn mode(path: &Path, value: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(value)).unwrap();
}

fn script(path: &Path, text: impl AsRef<[u8]>) {
    executable::write(path, text).unwrap();
    mode(path, 0o755);
}

fn permissions(path: &Path) -> u32 {
    fs::symlink_metadata(path).unwrap().permissions().mode() & 0o7777
}

/// Python's argv and text: a lone surrogate U+DC80..U+DCFF stands for one raw byte.
fn raw(text: &Text) -> OsString {
    let mut bytes = Vec::new();
    for &point in &text.codepoints {
        match point {
            0xdc80..=0xdcff => bytes.push((point - 0xdc00) as u8),
            _ => bytes.extend(char::from_u32(point).unwrap().to_string().into_bytes()),
        }
    }
    OsString::from_vec(bytes)
}

fn string(value: &PythonValue) -> OsString {
    match value {
        PythonValue::String(text) => raw(text),
        other => panic!("not a string: {other:?}"),
    }
}

fn field<'a>(value: &'a PythonValue, name: &str) -> &'a PythonValue {
    match value {
        PythonValue::Object(object) => object.get(name).unwrap(),
        other => panic!("not an object: {other:?}"),
    }
}

#[derive(Debug, PartialEq)]
enum Parsed {
    Run(OsString, BTreeMap<OsString, OsString>),
    Exit(String, OsString, OsString),
}

#[test]
fn runtime_manifest_arguments() {
    let fixture = python_json::parse(include_str!(
        "../../../tests/fixtures/runtime_manifest_args_e02a.json"
    ))
    .unwrap();
    let PythonValue::Array(records) = field(&fixture, "records") else {
        panic!("records are no array");
    };
    assert_eq!(records.len(), 250);
    let mut failures = Vec::new();
    for record in records {
        let PythonValue::Array(argv) = field(record, "argv") else {
            panic!("argv is no array");
        };
        let argv: Vec<_> = argv.iter().map(string).collect();
        let expected = match field(record, "result") {
            PythonValue::Object(result) if result.get("command").is_some() => {
                let Some(PythonValue::Object(options)) = result.get("options") else {
                    panic!("options are no object");
                };
                Parsed::Run(
                    string(result.get("command").unwrap()),
                    options.iter().map(|(k, v)| (raw(k), string(v))).collect(),
                )
            }
            result => {
                let PythonValue::Number(code) = field(result, "code") else {
                    panic!("code is no number");
                };
                Parsed::Exit(
                    code.token.clone(),
                    string(field(result, "stdout")),
                    string(field(result, "stderr")),
                )
            }
        };
        let actual = match parser::parse(argv.clone()) {
            parser::Parsed::Run { command, options } => Parsed::Run(
                command.into(),
                options.into_iter().map(|(k, v)| (k.into(), v)).collect(),
            ),
            parser::Parsed::Exit {
                code,
                stdout,
                stderr,
            } => Parsed::Exit(code.to_string(), stdout.into(), stderr.into()),
        };
        if actual != expected {
            failures.push(format!(
                "{argv:?}\n  expected {expected:?}\n  observed {actual:?}"
            ));
        }
    }
    report(records.len(), &failures);
}

fn manifest_case(root: &Path, case: &str) -> PathBuf {
    let base = root.parent().unwrap();
    fs::create_dir(root).unwrap();
    if case != "empty" {
        fs::write(root.join("tool"), (0..=255).collect::<Vec<u8>>()).unwrap();
        mode(&root.join("tool"), 0o751);
    }
    let manifest = root.join("runtime-manifest.json");
    match case {
        "plain" | "empty" => {}
        "replace" => {
            fs::write(&manifest, "OLD").unwrap();
            mode(&manifest, 0o777);
        }
        "unicode" => fs::write(root.join("\u{d55c}\u{1f600}\u{7f}"), "unicode").unwrap(),
        "symlink" => {
            symlink("absent", root.join("link")).unwrap();
            fs::create_dir(root.join("folder")).unwrap();
            symlink("folder", root.join("dirlink")).unwrap();
        }
        "transient" => {
            fs::create_dir(root.join("__pycache__")).unwrap();
            fs::write(root.join("__pycache__/x.pyc"), "ignored").unwrap();
            fs::write(root.join("x.pyo"), "ignored").unwrap();
        }
        "outside" => return base.join("outside.json"),
        "directory" => fs::create_dir(&manifest).unwrap(),
        "inside-link" => symlink("actual.json", &manifest).unwrap(),
        "outside-link" => {
            fs::write(base.join("actual.json"), "outside").unwrap();
            symlink("../actual.json", &manifest).unwrap();
        }
        "dangling-link" => symlink("../absent.json", &manifest).unwrap(),
        "nested" => return root.join("absent/manifest.json"),
        "normalize" => return root.join("absent/../runtime-manifest.json"),
        "unwritable" => mode(root, 0o500),
        other => panic!("no setup for {other}"),
    }
    manifest
}

#[test]
fn runtime_manifest_creation() {
    let fixture: Value = serde_json::from_str(include_str!(
        "../../../tests/fixtures/runtime_manifest_e02a/records.json"
    ))
    .unwrap();
    let records = fixture["records"].as_object().unwrap();
    assert_eq!(records.len(), 14);
    let temporary = regex::Regex::new(r"\.runtime-manifest\.json\.[A-Za-z0-9_]{8}\b").unwrap();
    let mut failures = Vec::new();
    for (case, expected) in records {
        let mut expected = expected.clone();
        if cfg!(target_os = "linux")
            && let Some(text) = expected["manifest"].as_str()
            && let Ok(mut manifest) = serde_json::from_str::<Value>(text)
        {
            // A link has one mode there, and the records those of macOS.
            for entry in manifest["entries"].as_array_mut().into_iter().flatten() {
                if entry["type"] == "symlink" {
                    entry["mode"] = json!(0o777);
                }
            }
            expected["manifest"] =
                json!(python_json::Value::from(&manifest).json_sorted(true) + "\n");
        }
        let expected = &expected;
        let temp = scratch();
        let root = temp.path().join("runtime");
        let manifest = manifest_case(&root, case);
        let output = Command::new(env!("CARGO_BIN_EXE_runtime-manifest"))
            .args(["create", "--runtime-root"])
            .arg(&root)
            .arg("--manifest")
            .arg(&manifest)
            .args(["--source-url", "https://example.invalid/provider.git"])
            .args(["--source-commit", &"a".repeat(40)])
            .args(["--constraints-sha256", &"b".repeat(64)])
            .env("HOME", temp.path())
            .output()
            .unwrap();
        let stderr = String::from_utf8(output.stderr)
            .unwrap()
            .replace(temp.path().to_str().unwrap(), "{BASE}");
        let written = fs::metadata(&manifest).ok().filter(fs::Metadata::is_file);
        let mut leftovers: Vec<_> = fs::read_dir(&root)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.starts_with(".runtime-manifest.json."))
            .collect();
        leftovers.sort();
        let actual = json!({
            "code": output.status.code(),
            "stdout": String::from_utf8(output.stdout).unwrap(),
            "stderr": temporary.replace_all(&stderr, ".runtime-manifest.json.{TEMP}"),
            "manifest": written.as_ref().map(|_| fs::read_to_string(&manifest).unwrap()),
            "mode": written.map(|meta| meta.permissions().mode() & 0o7777),
            "leftovers": leftovers,
        });
        mode(&root, 0o755);
        if actual != *expected {
            failures.push(format!(
                "{case}\n  expected {expected}\n  observed {actual}"
            ));
        }
    }
    report(records.len(), &failures);
}

const EXPORTS: [&str; 7] = [
    "PROJECT_DIR",
    "_MIR_RECEIPT",
    "_MIR_EXTERNAL_CLI",
    "_MIR_EXTERNAL_SHA",
    "_MIR_RUNTIME_ROOT",
    "_MIR_RUNTIME_MANIFEST",
    "_MIR_RUNTIME_MANIFEST_SHA",
];

fn startup_value(root: &Path, name: &str, state: &str) -> String {
    let startup = root.join("startup").to_str().unwrap().to_owned();
    match (name, state) {
        (_, "empty") => String::new(),
        ("SHELLOPTS", "defaults") => "braceexpand:hashall:interactive-comments".into(),
        ("SHELLOPTS", "set") => "xtrace".into(),
        ("SHELLOPTS", option) => option.into(),
        ("BASH_FUNC_command%%", "ignored") => "ignored".into(),
        ("BASH_ENV" | "ENV", "set") => startup,
        ("BASH_FUNC_command%%", "set") => "() { printf 'function\\n' > effect; return 1; }".into(),
        ("command", "set") => "() { printf 'legacy\\n' > effect; return 1; }".into(),
        ("BASH_FUNC_command()", "set") => "() { printf 'alternate\\n' > effect; return 1; }".into(),
        ("BASHOPTS", "set") => "extdebug".into(),
        ("CDPATH", "set") => ".".into(),
        ("IFS", "set") => "/".into(),
        ("POSIXLY_CORRECT" | "BASH_XTRACEFD", "set") => "1".into(),
        ("PS4", "set") => "$(printf trace > effect)".into(),
        ("GLOBIGNORE", "set") => "*".into(),
        ("LC_ALL" | "LANG", "set") => "C".into(),
        ("_", "set") => "OLD".into(),
        (name, "set") if EXPORTS.contains(&name) => "OLD".into(),
        other => panic!("no value for {other:?}"),
    }
}

fn tool(name: &str) -> PathBuf {
    std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|directory| directory.join(name))
        .find(|path| path.is_file())
        .unwrap_or_else(|| panic!("the receipt records need {name}"))
}

/// A receipt-bound runtime that prints whether `name` reached it.
fn startup_receipt(root: &Path, name: &str) -> PathBuf {
    let tools = root.join("tools");
    fs::create_dir(&tools).unwrap();
    for command in ["jq", "shasum", "awk", "dirname"] {
        symlink(tool(command), tools.join(command)).unwrap();
    }
    let external = root.join("runtime/bin/mir");
    fs::create_dir_all(external.parent().unwrap()).unwrap();
    let body = format!(
        "#!/bin/sh\nif [ \"$1\" = runtime-manifest ]; then exit 0; fi\nprintf '%s\\n' \"${{{name}-unset}}\"\n"
    );
    script(&external, &body);
    let manifest = root.join("runtime/runtime-manifest.json");
    fs::write(&manifest, "{}").unwrap();
    let receipt = root.join("project/.mir/bootstrap-receipt.json");
    fs::create_dir(receipt.parent().unwrap()).unwrap();
    let cli = json!({
        "executable": external, "sha256": digest::sha256(body.as_bytes()),
        "runtime_manifest": manifest, "runtime_manifest_sha256": digest::sha256(b"{}"),
    });
    fs::write(receipt, json!({"cli": cli}).to_string()).unwrap();
    tools
}

fn startup_setup(root: &Path, name: &str) -> PathBuf {
    for (directory, marker) in [("project", "ORIGINAL"), ("alternate", "ALTERNATE")] {
        let python = root.join(directory).join(".venv/bin/python");
        fs::create_dir_all(python.parent().unwrap()).unwrap();
        let body = if name == "_" {
            // Started by the kernel: a shell in between would replace `_` itself.
            "#!/usr/bin/awk -f\nBEGIN { print (\"_\" in ENVIRON) ? ENVIRON[\"_\"] : \"unset\" }\n"
                .to_owned()
        } else {
            // It takes the shell options from the environment; the `sh` of Ubuntu does not.
            format!(
                "#!/bin/bash\nprintf '{marker}\\n'\nprintf '%s\\n' \"${{PROJECT_DIR-unset}}\"\n"
            )
        };
        script(&python, body);
    }
    fs::create_dir(root.join("home")).unwrap();
    fs::write(
        root.join("startup"),
        format!(
            "printf 'startup\\n' > effect\nexport CLAUDE_PROJECT_DIR='{}'\n",
            root.join("alternate").display()
        ),
    )
    .unwrap();
    if EXPORTS.contains(&name) {
        startup_receipt(root, name)
    } else {
        root.join("empty-path")
    }
}

/// Every record, for the shipped launcher script and for the native launcher. Where the shell
/// would act before the launcher does, the native one leaves with 64, silent and without effect.
#[test]
fn launcher_startup_admission() {
    let fixture: Value = serde_json::from_str(include_str!(
        "../../../tests/fixtures/run_python_startup_1324a3c.json"
    ))
    .unwrap();
    let records = fixture["records"].as_array().unwrap();
    assert_eq!(records.len(), 98);
    let mut failures = Vec::new();
    for record in records {
        let name = record["name"].as_str().unwrap();
        let state = record["state"].as_str().unwrap();
        for native in [false, true] {
            let temp = scratch();
            // Bash quotes a path with a space in its trace; the records hold the quoted form.
            let root = temp.path().join("startup fixture");
            fs::create_dir(&root).unwrap();
            let path = startup_setup(&root, name);
            let launcher = root.join("launcher");
            let mut command = if native {
                Command::new(env!("CARGO_BIN_EXE_run-python-launcher"))
            } else {
                let shipped = Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../.claude/hooks/_lib/run-python.sh");
                fs::copy(shipped, &launcher).unwrap();
                let mut bash = Command::new("/bin/bash");
                bash.arg(&launcher);
                bash
            };
            if name != "_" {
                command.arg("-c");
            }
            command
                .arg("unused")
                .current_dir(&root)
                .env_clear()
                .env("HOME", root.join("home"))
                .env("PATH", path)
                .env("CLAUDE_PROJECT_DIR", root.join("project"));
            if state != "unset" {
                command.env(name, startup_value(&root, name, state));
            }
            let output = command.stdin(Stdio::null()).output().unwrap();
            let hex = |bytes: &[u8]| {
                let text = String::from_utf8(bytes.to_vec()).unwrap();
                // With `extdebug` the Bash of Linux looks for a debugger that is seldom installed.
                let debugger = ["bashdb-main.inc", "cannot start debugger"];
                let text: String = text
                    .split_inclusive('\n')
                    .filter(|line| !debugger.iter().any(|word| line.contains(word)))
                    .collect();
                // `verbose` shows the first line of the stand-in, too.
                let text = text.replace("#!/bin/bash\n", "#!/bin/sh\n");
                encode(text.replace(root.to_str().unwrap(), "${TMP}").as_bytes())
            };
            let actual = json!({
                "exit": output.status.code(),
                "stdout_hex": hex(&output.stdout),
                "stderr_hex": hex(&output.stderr),
                "effect_hex": fs::read(root.join("effect")).ok().map(|bytes| encode(&bytes)),
            });
            let expected = if native && record["decline"] == true {
                json!({"exit": 64, "stdout_hex": "", "stderr_hex": "", "effect_hex": null})
            } else {
                record["reference"].clone()
            };
            if actual != expected {
                failures.push(format!(
                    "{name} {state}, native={native}\n  expected {expected}\n  observed {actual}"
                ));
            }
        }
    }
    report(records.len(), &failures);
}

fn encode(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

const TARGET: &str = "x86_64-unknown-linux-gnu";
const ARTIFACT: &str =
    "#!/bin/sh\nprintf \"mir-project-hooks-v1\\nmir-project-hooks-compact-v1\\n\"\n";
const NAMES: [&str; 5] = [
    "bootstrap-gate",
    "runtime-verify",
    "executor-query",
    "delegation-gate",
    "project-hooks",
];
const MODES: [&str; 20] = [
    "valid",
    "existing",
    "replace",
    "bad-hash",
    "wrong-size",
    "truncated",
    "missing",
    "linked-target",
    "linked-parent",
    "readonly-parent",
    "local",
    "empty-local",
    "bad-provider",
    "missing-provider",
    "disabled",
    "unsupported",
    "url-leading-space",
    "url-leading-tab",
    "url-embedded-tab",
    "url-embedded-newline",
];
const HOOKS: [&str; 30] = [
    "valid",
    "check",
    "bad-schema",
    "bad-identity",
    "no-pin",
    "disabled",
    "unsupported",
    "bad-hash",
    "probe-failed",
    "bad-receipt",
    "linked-receipt",
    "bool-schema",
    "broken-receipt",
    "missing-plugins",
    "list-metadata",
    "missing-receipt",
    "nonexec",
    "probe-cr",
    "probe-timeout",
    "probe-delayed-descendant",
    "probe-pipe",
    "probe-large",
    "root-dotdot",
    "receipt-utf16",
    "receipt-utf32",
    "receipt-surrogate",
    "receipt-surrogate16",
    "receipt-surrogate32",
    "receipt-surrogate8",
    "null-plugins",
];

fn artifact(mode: &str) -> String {
    match mode {
        "probe-failed" => "#!/bin/sh\nexit 1\n".into(),
        "probe-cr" => ARTIFACT.replace("\\n", "\\r"),
        "probe-timeout" => "#!/bin/sh\nexec sleep 3\n".into(),
        "probe-delayed-descendant" => concat!(
            "#!/bin/sh\n(/bin/sleep 0.05; ",
            "printf \"mir-project-hooks-v1\\nmir-project-hooks-compact-v1\\n\") &\nexit 0\n"
        )
        .into(),
        "probe-pipe" => concat!(
            "#!/bin/sh\nif [ -p /dev/stdout ]; then ",
            "printf \"mir-project-hooks-v1\\nmir-project-hooks-compact-v1\\n\"; fi\n"
        )
        .into(),
        "probe-large" => format!(
            concat!(
                "#!/bin/sh\npad='{}'\ni=0\n",
                "while [ \"$i\" -lt 256 ]; do printf \"%s\\n\" \"$pad\"; ",
                "printf \"%s\\n\" \"$pad\" >&2; i=$((i+1)); done\n",
                "printf \"mir-project-hooks-v1\\nmir-project-hooks-compact-v1\\n\"\n"
            ),
            "x".repeat(1024)
        ),
        _ => ARTIFACT.into(),
    }
}

/// A receipt in the encodings Python's reader accepts, and with a lone surrogate in each.
fn encoded_receipt(mode: &str, sha: &str) -> Vec<u8> {
    let points: Vec<u32> = match mode {
        "receipt-surrogate" => "{\"path\": \"\\ud800\"}".chars().map(u32::from).collect(),
        "receipt-surrogate8" | "receipt-surrogate16" | "receipt-surrogate32" => "{\"path\": \""
            .chars()
            .map(u32::from)
            .chain([0xd800])
            .chain("\"}".chars().map(u32::from))
            .collect(),
        _ => receipt_text(sha).chars().map(u32::from).collect(),
    };
    match mode {
        "receipt-utf16" | "receipt-surrogate16" => [0xfeff]
            .iter()
            .chain(&points)
            .flat_map(|&point| u16::try_from(point).unwrap().to_le_bytes())
            .collect(),
        "receipt-utf32" | "receipt-surrogate32" => [0xfeff]
            .iter()
            .chain(&points)
            .flat_map(|point| point.to_le_bytes())
            .collect(),
        _ => points
            .iter()
            .flat_map(|&point| match char::from_u32(point) {
                Some(character) => character.to_string().into_bytes(),
                None => vec![0xed, 0xa0, 0x80],
            })
            .collect(),
    }
}

fn receipt_text(sha: &str) -> String {
    format!("{{\"path\": \".mir/bin/project-hooks\", \"sha256\": \"{sha}\"}}")
}

/// Prepare one installation and return its request.
fn install_case(temp: &Path, name: &str, mode_name: &str) -> Value {
    let root = temp.join("project");
    fs::create_dir(&root).unwrap();
    let source = temp.join("artifact");
    let body = artifact(mode_name);
    let sha = digest::sha256(body.as_bytes());
    executable::write(&source, &body).unwrap();
    let binary = if name == "hooks" {
        "project-hooks"
    } else {
        name
    };
    let destination = root.join(".mir/bin").join(binary);
    let folder = destination.parent().unwrap();
    let receipt = folder.join("project-hooks.json");
    let place = |bytes: &str, value: u32| {
        fs::create_dir_all(folder).unwrap();
        executable::write(&destination, bytes).unwrap();
        mode(&destination, value);
    };
    let (mut size, mut pinned) = (body.len(), sha.clone());
    let mut url = source.to_str().unwrap().to_owned();
    match mode_name {
        "existing" => place(&body, 0o755),
        "replace" => place("old\n", 0o700),
        "readonly-parent" => {
            place("old\n", 0o755);
            mode(folder, 0o500);
        }
        "linked-target" => {
            fs::create_dir_all(folder).unwrap();
            symlink(&source, &destination).unwrap();
        }
        "linked-parent" => {
            fs::create_dir(temp.join("outside")).unwrap();
            fs::create_dir(root.join(".mir")).unwrap();
            symlink(temp.join("outside"), folder).unwrap();
        }
        "bad-hash" => pinned = "0".repeat(64),
        "wrong-size" => size += 1,
        "truncated" => executable::write(&source, &body[..5]).unwrap(),
        "missing" => fs::remove_file(&source).unwrap(),
        "empty-local" => executable::write(&source, "").unwrap(),
        "url-leading-space" => url = format!(" file://{url}"),
        "url-leading-tab" => url = format!("\tfile://{url}"),
        "url-embedded-tab" => url = format!("fi\tle://{url}"),
        "url-embedded-newline" => url = format!("fi\nle://{url}"),
        "check" => {
            place(&body, 0o755);
            fs::write(&receipt, receipt_text(&sha)).unwrap();
        }
        "nonexec" => {
            place(&body, 0o600);
            fs::write(&receipt, receipt_text(&sha)).unwrap();
        }
        "bad-receipt" => {
            place(&body, 0o755);
            fs::write(&receipt, "{}").unwrap();
        }
        "broken-receipt" => {
            place("old\n", 0o755);
            fs::write(&receipt, "{").unwrap();
        }
        "linked-receipt" => {
            fs::create_dir_all(folder).unwrap();
            symlink(&source, &receipt).unwrap();
        }
        "root-dotdot" => fs::create_dir(root.join("nested")).unwrap(),
        encoded if encoded.starts_with("receipt-") => {
            place(&body, 0o755);
            fs::write(&receipt, encoded_receipt(encoded, &sha)).unwrap();
        }
        _ => {}
    }

    let pin = json!({"url": url, "size": size, "sha256": pinned});
    let targets = if mode_name == "no-pin" {
        json!({})
    } else {
        json!({TARGET: pin})
    };
    let mut metadata = json!({
        "schema_version": 1,
        "provider_revision": "a".repeat(40),
        "plugins": {"mir-lifecycle-hooks": {}},
        "native_artifacts": {binary: {
            "plugin": "mir-lifecycle-hooks", "install_path": format!("bin/{binary}"),
            "targets": targets,
        }},
    });
    match mode_name {
        "bad-schema" => metadata["schema_version"] = json!(2),
        "bool-schema" => metadata["schema_version"] = json!(true),
        "bad-identity" => metadata["provider_revision"] = json!("bad"),
        "null-plugins" => metadata["plugins"] = Value::Null,
        "missing-plugins" => {
            metadata.as_object_mut().unwrap().remove("plugins");
        }
        "list-metadata" => metadata = json!([]),
        _ => {}
    }
    let provider = temp.join("provider");
    fs::create_dir_all(provider.join(".mir")).unwrap();
    let lock = provider.join(".mir/capability-lock.json");
    match mode_name {
        "missing-provider" => {}
        "bad-provider" => fs::write(lock, "{").unwrap(),
        _ => fs::write(lock, metadata.to_string()).unwrap(),
    }
    let check = matches!(
        mode_name,
        "check" | "bad-receipt" | "broken-receipt" | "missing-receipt" | "nonexec"
    ) || mode_name.starts_with("receipt-");
    let mut request = json!({
        "operation": if name == "hooks" { "project-hooks" } else { "install-artifact" },
        "root": root,
        "name": binary,
        "target": (mode_name != "unsupported").then_some(TARGET),
        "source_root": provider,
        "metadata": metadata,
        "pin": pin,
        "disabled": mode_name == "disabled",
        "action": if check { "check" } else { "install" },
    });
    if mode_name == "root-dotdot" {
        request["root"] = json!(root.join("nested/.."));
    }
    if matches!(mode_name, "local" | "empty-local") {
        request["local_source"] = json!(source);
    }
    request
}

fn tree(temp: &Path, folder: &Path, rows: &mut Map<String, Value>) {
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        let row = if path.is_symlink() {
            let link = fs::read_link(&path).unwrap();
            json!({"link": link.to_str().unwrap().replace(temp.to_str().unwrap(), "<tmp>")})
        } else if path.is_dir() {
            tree(temp, &path, rows);
            json!({"mode": permissions(&path), "dir": true})
        } else {
            json!({"mode": permissions(&path), "hex": encode(&fs::read(&path).unwrap())})
        };
        let name = path.strip_prefix(temp.join("project")).unwrap();
        rows.insert(name.to_str().unwrap().to_owned(), row);
    }
}

fn install(temp: &Path, request: &Value) -> Output {
    let stdin = temp.join("request.json");
    fs::write(&stdin, request.to_string()).unwrap();
    Command::new(env!("CARGO_BIN_EXE_adoption-install"))
        .env_remove("MIR_CAPABILITY_NATIVE_ARTIFACTS")
        .stdin(fs::File::open(stdin).unwrap())
        .output()
        .unwrap()
}

#[test]
fn artifact_and_project_hooks_installation() {
    let records: BTreeMap<String, Value> =
        serde_json::from_str(include_str!("fixtures/stage-e02b-install.json")).unwrap();
    assert_eq!(records.len(), 130);
    let cases: Vec<_> = NAMES
        .iter()
        .flat_map(|name| MODES.iter().map(move |mode| (*name, *mode)))
        .chain(HOOKS.iter().map(|mode| ("hooks", *mode)))
        .collect();
    let replayed: BTreeSet<_> = cases.iter().map(|(n, m)| format!("{n}:{m}")).collect();
    assert_eq!(replayed, records.keys().cloned().collect());
    let mut failures = Vec::new();
    for (name, mode_name) in cases {
        let temp = scratch();
        let request = install_case(temp.path(), name, mode_name);
        let output = install(temp.path(), &request);
        let text = |bytes: &[u8]| {
            let text = String::from_utf8(bytes.to_vec()).unwrap();
            text.replace(temp.path().to_str().unwrap(), "<tmp>")
        };
        let mut rows = Map::new();
        tree(temp.path(), &temp.path().join("project"), &mut rows);
        let actual = json!({
            "code": output.status.code(),
            "stdout": text(&output.stdout),
            "stderr": text(&output.stderr),
            "tree": rows,
        });
        if mode_name == "readonly-parent" {
            mode(&temp.path().join("project/.mir/bin"), 0o755);
        }
        let expected = &records[&format!("{name}:{mode_name}")];
        if actual != *expected {
            failures.push(format!(
                "{name}:{mode_name}\n  expected {expected}\n  observed {actual}"
            ));
        }
    }
    report(records.len(), &failures);
}
