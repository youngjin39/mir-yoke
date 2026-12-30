use super::{Error, LIMIT, Result, captures, json, p};
use serde_json::{Map, Value};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
};
fn object(v: &Value) -> Result<&Map<String, Value>> {
    v.as_object().ok_or(Error::Shape)
}
pub(crate) fn message_text(message: &Value) -> Result<String> {
    let m = object(message)?;
    let empty = json!([]);
    let content = m.get("content").unwrap_or(&empty);
    if let Some(s) = content.as_str() {
        return Ok(s.to_owned());
    }
    let mut out = Vec::new();
    for item in content.as_array().ok_or(Error::Shape)? {
        let item = object(item)?;
        if ["text", "output_text", "input_text"]
            .contains(&item.get("type").and_then(Value::as_str).unwrap_or(""))
        {
            out.push(
                item.get("text")
                    .map_or(Ok(""), |v| v.as_str().ok_or(Error::Shape))?,
            );
        }
    }
    Ok(out.join("\n"))
}
pub(crate) fn hook_prompts(row: &Value) -> Result<Vec<(String, String)>> {
    let row = object(row)?;
    let empty = json!({});
    let payload = row.get("payload").unwrap_or(&empty);
    if row.get("type").and_then(Value::as_str) == Some("response_item")
        && object(payload)?.get("role").and_then(Value::as_str) == Some("user")
    {
        let text = message_text(payload)?;
        let pat = format!("\\A(?:{})\\z", p::HOOK_PROMPTS[0]);
        return Ok(captures(&pat, &text, false)?
            .into_iter()
            .map(|m| {
                (
                    m.groups[1].clone().unwrap_or_default(),
                    m.groups[2].clone().unwrap_or_default(),
                )
            })
            .collect());
    }
    if row.get("type").and_then(Value::as_str) == Some("event_msg")
        && object(payload)?.get("type").and_then(Value::as_str) == Some("item_completed")
    {
        let item = object(object(payload)?.get("item").unwrap_or(&empty))?;
        if item.get("type").and_then(Value::as_str) == Some("HookPrompt") {
            let empty = json!([]);
            let fragments = item
                .get("fragments")
                .unwrap_or(&empty)
                .as_array()
                .ok_or(Error::Shape)?;
            return fragments
                .iter()
                .map(|item| {
                    let m = object(item)?;
                    Ok((
                        m.get("hookRunId")
                            .map_or(Ok(""), |v| v.as_str().ok_or(Error::Shape))?
                            .to_owned(),
                        m.get("text")
                            .map_or(Ok(""), |v| v.as_str().ok_or(Error::Shape))?
                            .to_owned(),
                    ))
                })
                .collect();
        }
    }
    Ok(vec![])
}
// Own the opened resource so refusal closes it before returning.
#[cfg(any(windows, test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FileIdentity {
    pub volume: u64,
    pub index: u64,
}
#[cfg(any(windows, test))]
fn verified_file<T>(
    before: FileIdentity,
    opened: T,
    identity: impl FnOnce(&T) -> Result<FileIdentity>,
) -> Result<T> {
    if before != identity(&opened)? {
        return Err(std::io::Error::other("transcript changed while opening").into());
    }
    Ok(opened)
}
/// The largest part of a transcript that is searched for the request of the current turn.
const WINDOW: u64 = 64 * LIMIT as u64;
/// Whether the session says that it keeps no transcript: an empty path, or one without a file.
/// An event that lacks the field is no such statement.
pub(crate) fn no_transcript(event: &Value) -> bool {
    match event.get("transcript_path") {
        None => false,
        Some(Value::Null) => true,
        Some(path) => path.as_str().is_some_and(|path| {
            path.is_empty()
                || std::fs::symlink_metadata(path)
                    .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
        }),
    }
}
fn open(event: &Value) -> Result<File> {
    let path = Path::new(event["transcript_path"].as_str().ok_or(Error::Shape)?);
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x00200000);
    }
    #[cfg(windows)]
    let before = {
        use std::os::windows::fs::MetadataExt;
        let metadata = std::fs::symlink_metadata(path)?;
        if !metadata.is_file() || metadata.file_attributes() & 0x400 != 0 {
            return Err(Error::Shape);
        }
        let checked = options.open(path)?;
        crate::transcript_windows::identity(&checked)?
    };
    let file = options.open(path)?;
    #[cfg(windows)]
    let file = verified_file(before, file, |file| {
        Ok(crate::transcript_windows::identity(file)?)
    })?;
    if !file.metadata()?.is_file() || std::fs::symlink_metadata(path)?.file_type().is_symlink() {
        return Err(Error::Shape);
    }
    Ok(file)
}
/// One row. A text cut inside an emoji leaves half of a pair, which serde refuses.
fn row(line: &[u8]) -> Result<Value> {
    serde_json::from_slice(line).or_else(|error| {
        let value = crate::python_json::parse_stdin_with_limit(line, WINDOW as usize)
            .map_err(|_| Error::from(error))?;
        let row = value.to_serde();
        crate::python_json::discard(value);
        Ok(row)
    })
}
/// The request that a row holds, when the user wrote it.
fn request(row: &Value) -> Result<Option<Value>> {
    let r = object(row)?;
    let empty = json!({});
    let payload = r.get("payload").unwrap_or(&empty);
    let kind = r.get("type").and_then(Value::as_str);
    if kind == Some("user") && !r.get("isMeta").is_some_and(truthy) {
        let message = r.get("message").ok_or(Error::Shape)?;
        let m = object(message)?;
        let content = m.get("content").cloned().unwrap_or(json!([]));
        let text = if content.is_string() {
            true
        } else {
            let mut text = false;
            for item in content.as_array().ok_or(Error::Shape)? {
                if object(item)?.get("type").and_then(Value::as_str) == Some("text") {
                    text = true;
                    break;
                }
            }
            text
        };
        if text {
            return Ok(Some(Value::String(message_text(message)?)));
        }
    } else if kind == Some("response_item")
        && object(payload)?.get("role").and_then(Value::as_str) == Some("user")
        && hook_prompts(row)?.is_empty()
    {
        return Ok(Some(Value::String(message_text(payload)?)));
    } else if kind == Some("event_msg")
        && object(payload)?.get("type").and_then(Value::as_str) == Some("user_message")
    {
        return Ok(Some(
            object(payload)?.get("message").ok_or(Error::Shape)?.clone(),
        ));
    }
    Ok(None)
}
/// Elements that Claude Code writes into rows of the user. The words behind a command are in
/// `command-args`, and those are the person's.
const CLIENT: [&str; 6] = [
    "task-notification",
    "system-reminder",
    "command-name",
    "command-message",
    "local-command-stdout",
    "local-command-stderr",
];
/// Whether a row of Claude Code holds no word of the person. The first form decides whether it
/// is a row of the client, so a command that starts a turn (`command-message` is first) is none.
fn by_client(row: &Value, text: &str) -> bool {
    let mut rest = text.trim_start();
    if row["type"] != "user" || rest.is_empty() || rest.starts_with("<command-message>") {
        return false;
    }
    while !rest.is_empty() {
        let end = if rest.starts_with("[Request interrupted by user") {
            "]".to_owned()
        } else if let Some(name) = CLIENT.iter().find(|name| {
            let tag = rest.strip_prefix('<').and_then(|r| r.strip_prefix(*name));
            tag.is_some_and(|tag| tag.starts_with('>'))
        }) {
            format!("</{name}>")
        } else if let Some(args) = rest.strip_prefix("<command-args>") {
            let Some(args) = args.trim_start().strip_prefix("</command-args>") else {
                return false;
            };
            rest = args.trim_start();
            continue;
        } else {
            return false;
        };
        rest = rest
            .split_once(&end)
            .map_or("", |(_, rest)| rest)
            .trim_start();
    }
    true
}
/// The request of the current turn, and the bytes from its row to the end. The search goes
/// backwards from the end, so a long turn costs more and nothing before the request counts.
/// Where the person wrote nothing, the last row of the client counts.
fn turn_tail(event: &Value) -> Result<(String, Vec<u8>)> {
    let mut file = open(event)?;
    let len = file.seek(SeekFrom::End(0))?;
    let mut window = LIMIT as u64;
    loop {
        let start = len.saturating_sub(window);
        file.seek(SeekFrom::Start(start))?;
        let mut tail = Vec::new();
        (&mut file).take(len - start).read_to_end(&mut tail)?;
        let mut client = None;
        let mut end = tail.len();
        while end > 0 {
            let line = tail[..end]
                .iter()
                .rposition(|b| *b == b'\n')
                .map_or(0, |i| i + 1);
            // The window may start inside a row.
            if line == 0 && start > 0 {
                break;
            }
            let bytes = &tail[line..end];
            // Every form of a request names its author; other rows need no parsing here.
            if bytes.windows(5).any(|part| part == b"\"user") {
                match row(bytes) {
                    Ok(value) => {
                        if let Some(prompt) = request(&value)? {
                            let prompt = prompt.as_str().ok_or(Error::Shape)?.to_owned();
                            if !by_client(&value, &prompt) {
                                tail.drain(..line);
                                return Ok((prompt, tail));
                            }
                            client.get_or_insert((prompt, line));
                        }
                    }
                    // The client may still write the last row.
                    Err(_) if end == tail.len() => {}
                    Err(error) => return Err(error),
                }
            }
            end = line.saturating_sub(1);
        }
        if start == 0 || window >= WINDOW {
            let (prompt, line) = client.ok_or(Error::Shape)?;
            tail.drain(..line);
            return Ok((prompt, tail));
        }
        window *= 4;
    }
}
/// The request alone; the guard asks for it before each tool call.
pub(crate) fn current_request(event: &Value) -> Result<String> {
    Ok(turn_tail(event)?.0)
}
pub(crate) fn current_turn(event: &Value) -> Result<(String, Vec<Value>)> {
    let (prompt, tail) = turn_tail(event)?;
    let lines: Vec<&[u8]> = tail
        .split(|b| *b == b'\n')
        .filter(|line| !line.trim_ascii().is_empty())
        .collect();
    let mut rows = Vec::with_capacity(lines.len());
    for (index, line) in lines.iter().enumerate() {
        match row(line) {
            Ok(value) => rows.push(value),
            Err(_) if index + 1 == lines.len() && !tail.ends_with(b"\n") => {}
            Err(error) => return Err(error),
        }
    }
    Ok((prompt, rows))
}
pub(super) fn transcript_turn(event: &Value) -> Result<(String, String)> {
    let (prompt, rows) = current_turn(event)?;
    let mut body = String::new();
    for row in rows {
        let r = object(&row)?;
        let kind = r.get("type").and_then(Value::as_str);
        let empty = json!({});
        let message = r
            .get(if kind == Some("assistant") {
                "message"
            } else {
                "payload"
            })
            .unwrap_or(&empty);
        if kind == Some("assistant")
            || (kind == Some("response_item")
                && object(message)?.get("role").and_then(Value::as_str) == Some("assistant")
                && (object(message)?.get("phase").is_none_or(Value::is_null)
                    || object(message)?.get("phase").and_then(Value::as_str)
                        == Some("final_answer")))
        {
            let text = message_text(message)?;
            if !text.is_empty() {
                body = text;
            }
        }
    }
    Ok((prompt, body))
}
pub(crate) fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(m) => !m.is_empty(),
    }
}

#[cfg(all(test, unix))]
mod open_tests {
    use super::*;

    /// The open itself refuses the link; the look at the name behind it can come too late.
    #[test]
    fn a_link_is_refused_by_the_open() {
        let folder = tempfile::tempdir().unwrap();
        let (file, link) = (folder.path().join("file"), folder.path().join("link"));
        std::fs::write(&file, "{}\n").unwrap();
        std::os::unix::fs::symlink(&file, &link).unwrap();
        assert!(open(&json!({"transcript_path": file})).is_ok());
        let refused = open(&json!({"transcript_path": link}));
        assert!(matches!(refused, Err(Error::Io(e)) if e.raw_os_error() == Some(libc::ELOOP)));
    }
}

#[cfg(test)]
mod identity_tests {
    use super::*;
    use std::cell::Cell;
    struct Opened<'a>(&'a Cell<bool>);
    impl Drop for Opened<'_> {
        fn drop(&mut self) {
            self.0.set(true);
        }
    }
    fn changed_identity_closes_file(volume: u64, index: u64) {
        let closed = Cell::new(false);
        let result = verified_file(
            FileIdentity {
                volume: 1,
                index: 2,
            },
            Opened(&closed),
            |_| Ok(FileIdentity { volume, index }),
        );
        assert!(
            matches!(result, Err(Error::Io(ref e)) if e.to_string() == "transcript changed while opening")
        );
        assert!(closed.get(), "refusal leaked the opened file");
    }
    #[test]
    fn changed_volume_refuses_and_closes_file() {
        changed_identity_closes_file(3, 2);
    }
    #[test]
    fn changed_index_refuses_and_closes_file() {
        changed_identity_closes_file(1, 3);
    }
    #[test]
    fn unchanged_identity_keeps_file_open() {
        let closed = Cell::new(false);
        let id = FileIdentity {
            volume: 1,
            index: 2,
        };
        let opened = verified_file(id, Opened(&closed), |_| Ok(id)).ok().unwrap();
        assert!(!closed.get());
        drop(opened);
        assert!(closed.get());
    }
}
