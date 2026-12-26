// Keep the Python captures intact. The native root adds five families to their help.
pub fn native_help(mut bytes: Vec<u8>) -> Vec<u8> {
    // Named exemption: the reference's `loop next --json` prints no summary and no heading.
    for (id, fields) in [
        ("null", r#""step_summary": null, "task_heading": null, "#),
        (
            "1",
            r#""step_summary": "TODO", "task_heading": "Active Task", "#,
        ),
    ] {
        let before = format!("\"step_id\": {id}, ");
        let old = format!("{before}\"tdd_category\"");
        if let Some(at) = bytes.windows(old.len()).position(|w| w == old.as_bytes()) {
            let at = at + before.len();
            bytes.splice(at..at, fields.bytes());
        }
    }
    // The frozen console also exercises UTF-16LE and UTF-32LE.
    for width in [1, 2, 4] {
        let encode = |s: &str| {
            s.bytes()
                .flat_map(|b| u32::from(b).to_le_bytes().into_iter().take(width))
                .collect::<Vec<_>>()
        };
        if bytes.ends_with(&encode("runtime-manifest\n")) {
            bytes.truncate(bytes.len() - width);
            bytes.extend(encode(", settings, test\n"));
            let after = encode("capability, ");
            if let Some(at) = bytes.windows(after.len()).position(|w| w == after) {
                let at = at + after.len();
                bytes.splice(at..at, encode("check, "));
            }
            let next = encode("policy, ");
            if let Some(at) = bytes.windows(next.len()).position(|w| w == next) {
                bytes.splice(at..at, encode("ontology, "));
            }
            let next = encode("project-hooks, ");
            if let Some(at) = bytes.windows(next.len()).position(|w| w == next) {
                bytes.splice(at..at, encode("problem, "));
            }
            break;
        }
    }
    bytes
}
