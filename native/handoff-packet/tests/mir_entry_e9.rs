#[path = "support/parent_help.rs"]
mod parent_help;
use serde_json::Value;
use std::{fs, process::Command};

#[test]
fn frozen_context_parser_and_removed_cwd() {
    let captured: Vec<Value> = serde_json::from_str(include_str!("fixtures/y-e9.json")).unwrap();
    let mut records: Vec<Value> = captured.iter().map(parent_help::current).collect();
    records
        .extend(serde_json::from_str::<Vec<Value>>(include_str!("fixtures/y-e10.json")).unwrap());
    records.extend(
        serde_json::from_str::<Vec<Value>>(include_str!("fixtures/e10_constructor.json")).unwrap(),
    );
    records
        .extend(serde_json::from_str::<Vec<Value>>(include_str!("fixtures/y-e11.json")).unwrap());
    records.extend(
        serde_json::from_str::<Vec<Value>>(include_str!("fixtures/y-e12a-parser.json")).unwrap(),
    );
    records.extend(
        serde_json::from_str::<Vec<Value>>(include_str!("fixtures/y-e12d-cli.json")).unwrap(),
    );
    if cfg!(windows) {
        // This file is produced only by the pinned Python on the PC. A missing
        // capture must fail, rather than silently projecting Unix console bytes.
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/y-e9-console-windows.json");
        let capture: Value = serde_json::from_slice(
            &fs::read(path).expect("PC capture required: generate_y_e9_console.py"),
        )
        .unwrap();
        assert_eq!(capture["platform"], "win32");
        assert_eq!(
            capture["reference_pin"],
            "5f8f69f94e09b64c5e4d07d329ed17797c35e6cb"
        );
        let captured = capture["records"].as_array().unwrap();
        records = captured.iter().map(parent_help::current).collect();
        assert_eq!(records.len(), 213);
    }
    // Exempt since 2026-12-24: the records name the character of the key that no header can
    // hold. The message names only its place now.
    let mut exempt = 0;
    for record in &mut records {
        let stdout = record["stdout"].as_str().unwrap();
        let told = stdout.replace("encode character '\\xfc' in", "encode character in");
        exempt += usize::from(told != stdout);
        record["stdout"] = told.into();
    }
    assert_eq!(exempt, 6, "the exemption has another use");
    // Exempt since 2026-12-24: the help of a pull names the limits of --k, and a number outside
    // of them is refused before the database is looked for. The records were made before.
    let longest = "9".repeat(4300);
    let outside = [
        "999999999999999999999",
        "-999999999999999999999",
        &longest,
        "\u{1c50}",
        "-0",
    ];
    let (mut helps, mut refused) = (0, 0);
    for record in &mut records {
        let [stdout, stderr] = ["stdout", "stderr"].map(|key| record[key].as_str().unwrap());
        let told = stdout.replace("results (default: 8)", "results, 1 to 50 (default: 8)");
        helps += usize::from(told != stdout);
        let end = if format!("{stdout}{stderr}").ends_with("\r\n") {
            "\r\n"
        } else {
            "\n"
        };
        let argv = record["argv"].as_array().unwrap().iter();
        let k = argv.skip_while(|a| *a != "--k").nth(1);
        let k = k.and_then(Value::as_str).filter(|k| outside.contains(k));
        let line = k
            .map(|k| format!("context pull refused: --k is {k}, it must be between 1 and 50{end}"));
        record["stdout"] = told.into();
        if let Some(line) = line {
            refused += 1;
            record["exit"] = 2.into();
            record["stdout"] = line.into();
            record["stderr"] = "".into();
        }
    }
    let uses = if cfg!(windows) { (7, 5) } else { (10, 5) };
    assert_eq!((helps, refused), uses, "the exemption has another use");
    let mut failures = Vec::new();
    for r in records {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let gone = root.join("gone");
        fs::create_dir(&gone).unwrap();
        fs::write(root.join("invalid.pem"), b"not a certificate\n").unwrap();
        fs::write(root.join("bad.db"), b"not a database").unwrap();
        if let Some(config) = r["config"].as_str() {
            fs::create_dir(root.join("notes")).unwrap();
            fs::write(root.join("harness_a.toml"), config).unwrap();
        }
        if r["config"].is_string()
            || r["argv"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v == "valid.db")
        {
            use handoff_packet::mir_core::memory::store;
            let c = store::connect(
                &root.join(if r["config"].is_string() {
                    "memory.db"
                } else {
                    "valid.db"
                }),
                store::ConnectOptions {
                    timeout: None,
                    vec_loading: store::VecLoading::Bundled,
                },
            )
            .unwrap();
            store::apply_migrations(&c.conn).unwrap();
        }
        let mut command = if r["removed"] == true {
            if !cfg!(unix) {
                continue;
            }
            let mut shell = Command::new("/bin/sh");
            shell.args(["-c", "cd gone && rmdir ../gone && exec \"$@\"", "seam"]);
            shell.arg(env!("CARGO_BIN_EXE_mir"));
            shell
        } else {
            Command::new(env!("CARGO_BIN_EXE_mir"))
        };
        command
            .args(r["argv"].as_array().unwrap().iter().map(|v| {
                v.as_str()
                    .unwrap()
                    .replace("{ROOT}", root.to_str().unwrap())
            }))
            .env_clear()
            .env("HOME", &root)
            .env("TMPDIR", &root)
            .current_dir(&root);
        if cfg!(windows) {
            command.env("USERPROFILE", &root);
            for key in ["SystemRoot", "WINDIR"] {
                if let Some(value) = std::env::var_os(key) {
                    command.env(key, value);
                }
            }
        }
        if let Some(key) = r["key"].as_str() {
            command.env("FAKE_KEY", key);
        }
        if let Some(bytes) = r["key_bytes"].as_array() {
            #[cfg(unix)]
            {
                use std::os::unix::ffi::OsStringExt;
                command.env(
                    "FAKE_KEY",
                    std::ffi::OsString::from_vec(
                        bytes.iter().map(|b| b.as_u64().unwrap() as u8).collect(),
                    ),
                );
            }
            #[cfg(not(unix))]
            {
                let _ = bytes;
                continue;
            }
        }
        if let Some(env) = r["env"].as_object() {
            command.envs(env.iter().map(|(k, v)| (k, v.as_str().unwrap())));
        }
        let out = command.output().unwrap();
        let actual = serde_json::json!({"exit":out.status.code(),
            "stdout":String::from_utf8(out.stdout).unwrap().replace(root.to_str().unwrap(), "{ROOT}"),
            "stderr":String::from_utf8(out.stderr).unwrap().replace(root.to_str().unwrap(), "{ROOT}")});
        if actual["exit"] != r["exit"]
            || actual["stdout"] != parent_help::stdout(r["stdout"].as_str().unwrap())
            || actual["stderr"] != r["stderr"]
        {
            failures.push(format!(
                "argv={} removed={}: {actual} != {r}",
                r["argv"], r["removed"]
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The Windows capture runs only there, so its exemption is compared here: each of its usages
/// is that of the same call in the other files, with the line ends of Windows.
#[test]
fn the_windows_usages_name_the_same_commands() {
    let read = |text| serde_json::from_str::<Value>(text).unwrap();
    let windows = read(include_str!("fixtures/y-e9-console-windows.json"));
    let unix = [
        parent_help::current(&read(include_str!("fixtures/y-e9.json"))),
        read(include_str!("fixtures/y-e10.json")),
        read(include_str!("fixtures/y-e11.json")),
        read(include_str!("fixtures/y-e12a-parser.json")),
    ];
    let unix: Vec<_> = unix
        .iter()
        .flat_map(|file| file.as_array().unwrap())
        .collect();
    let mut compared = 0;
    for r in windows["records"].as_array().unwrap() {
        let r = parent_help::current(r);
        for stream in ["stdout", "stderr"] {
            let text = r[stream].as_str().unwrap();
            if text.starts_with("usage: mir context [")
                || text.starts_with("usage: mir context sync")
            {
                let same = |u: &&&Value| u["argv"] == r["argv"];
                let same = unix.iter().find(same).unwrap()[stream].as_str().unwrap();
                let same = parent_help::stdout(same);
                assert_eq!(text, same.replace('\n', "\r\n"), "{}", r["argv"]);
                compared += 1;
            }
        }
    }
    assert_eq!(compared, 45);
}
