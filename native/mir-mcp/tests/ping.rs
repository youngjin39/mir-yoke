use std::io::Write as _;
use std::process::{Command, Stdio};

/// A client asks with `ping` whether the server lives, also before the session is open.
#[test]
fn a_ping_gets_an_empty_result() {
    let ping = |id: u8| format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"ping"}}"#);
    let frames = [
        ping(1),
        r#"{"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":"2025-11-25",
            "capabilities":{},"clientInfo":{"name":"test","version":"1"}}}"#
            .replace('\n', ""),
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#.to_owned(),
        ping(3),
        r#"{"jsonrpc":"2.0","id":4,"method":"ping","params":{"text":"x"}}"#.to_owned(),
    ];
    let mut child = Command::new(env!("CARGO_BIN_EXE_mir-mcp"))
        .args(["--reference-python", "python3", "--reference-script"])
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../plugins/mir-mcp/mir_mcp.py"
        ))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    input
        .write_all((frames.join("\n") + "\n").as_bytes())
        .unwrap();
    drop(input);
    let output = child.wait_with_output().unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    let replies: Vec<serde_json::Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let answer = |id: i64| serde_json::json!({"jsonrpc":"2.0","id":id,"result":{}});
    assert_eq!(replies.len(), 4, "{text}");
    assert_eq!(
        (&replies[0], &replies[2]),
        (&answer(1), &answer(3)),
        "{text}"
    );
    assert_eq!(replies[3]["error"]["data"]["code"], "E_SCHEMA", "{text}");
}
