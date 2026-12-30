//! Merge-gate classifier: does a shell command run `gh pr merge`, also as arguments of another
//! command? The shell reader finds what Bash would run. A second look finds the words anywhere:
//! heredocs are removed first, then comments; the rest is split into POSIX-like words.
use handoff_packet::shell_read::{Search, runs};

enum Token {
    Word(Vec<u8>),
    Sep,
}

/// `Ok(true)` when Bash would run `gh pr merge` or when three consecutive words are exactly `gh`,
/// `pr`, `merge`; `Err(())` when the command has an unterminated quote or a trailing lone backslash, or
/// when the reader stopped before its end.
pub fn pr_merge_hit(command: &str) -> Result<bool, ()> {
    let read = runs(command, Search::Merge).map_err(|_| ())?.ok_or(());
    if read == Ok(true) {
        return read;
    }
    let text = strip_heredocs(command);
    // The reader knows more quotes than this look.
    let Ok(tokens) = tokens(text.as_bytes()) else {
        return read;
    };
    Ok(tokens.windows(3).any(|w| {
        matches!(w, [Token::Word(a), Token::Word(b), Token::Word(c)]
            if a == b"gh" && b == b"pr" && c == b"merge")
    }))
}

fn is_sep(c: u8) -> bool {
    matches!(c, b';' | b'&' | b'|' | b'(' | b')' | b'<' | b'>')
}

fn is_space(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | b'\r')
}

/// Removes every terminated heredoc (operator, delimiter, body and terminator line). The rest of
/// the operator line stays; a heredoc without a terminator line stays as ordinary text.
fn strip_heredocs(command: &str) -> String {
    let mut text = command.to_owned();
    let mut from = 0;
    while let Some(op) = find_operator(text.as_bytes(), from) {
        match heredoc(text.as_bytes(), op) {
            Some((delimiter_end, body_start, body_end)) => {
                text.replace_range(body_start..body_end, "");
                text.replace_range(op..delimiter_end, "");
                from = op;
            }
            None => from = op + 2,
        }
    }
    text
}

/// The next `<<` at or after `from`. In `<<<` the third `<` leaves the delimiter empty, and the
/// caller then skips both, so a here-string is never taken for a heredoc.
fn find_operator(b: &[u8], from: usize) -> Option<usize> {
    b[from..]
        .windows(2)
        .position(|w| w == b"<<")
        .map(|p| from + p)
}

/// For the operator at `op`: the end of its delimiter word and the byte range of body plus
/// terminator line; `None` when it is not a heredoc or has no terminator line.
fn heredoc(b: &[u8], op: usize) -> Option<(usize, usize, usize)> {
    let mut j = op + 2;
    if b.get(j) == Some(&b'-') {
        j += 1;
    }
    while matches!(b.get(j), Some(b' ' | b'\t')) {
        j += 1;
    }
    let quote = match b.get(j) {
        Some(&q @ (b'\'' | b'"')) => {
            j += 1;
            Some(q)
        }
        _ => None,
    };
    let start = j;
    while b
        .get(j)
        .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
    {
        j += 1;
    }
    let delimiter = &b[start..j];
    if delimiter.is_empty() {
        return None;
    }
    if let Some(q) = quote {
        if b.get(j) != Some(&q) {
            return None;
        }
        j += 1;
    }
    if b.get(j).is_some_and(|&c| !is_space(c) && !is_sep(c)) {
        return None;
    }
    let body_start = j + b[j..].iter().position(|&c| c == b'\n')? + 1;
    let mut line = body_start;
    while line < b.len() {
        let end = b[line..]
            .iter()
            .position(|&c| c == b'\n')
            .map_or(b.len(), |p| line + p);
        let mut first = line;
        while first < end && b[first] == b'\t' {
            first += 1;
        }
        if &b[first..end] == delimiter {
            return Some((j, body_start, (end + 1).min(b.len())));
        }
        line = end + 1;
    }
    None
}

/// Splits the text into words and separator tokens, dropping comments and quote characters.
fn tokens(b: &[u8]) -> Result<Vec<Token>, ()> {
    let mut out = Vec::new();
    let mut word = Vec::new();
    let mut open = false;
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        i += 1;
        match c {
            _ if is_space(c) || is_sep(c) => {
                if open {
                    out.push(Token::Word(std::mem::take(&mut word)));
                    open = false;
                }
                if is_sep(c) {
                    out.push(Token::Sep);
                }
            }
            b'#' if !open => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'\\' => {
                word.push(*b.get(i).ok_or(())?);
                i += 1;
                open = true;
            }
            b'\'' => {
                let len = b[i..].iter().position(|&x| x == b'\'').ok_or(())?;
                word.extend_from_slice(&b[i..i + len]);
                i += len + 1;
                open = true;
            }
            b'"' => {
                loop {
                    match *b.get(i).ok_or(())? {
                        b'"' => break,
                        b'\\' => {
                            i += 1;
                            word.push(*b.get(i).ok_or(())?);
                        }
                        x => word.push(x),
                    }
                    i += 1;
                }
                i += 1;
                open = true;
            }
            _ => {
                word.push(c);
                open = true;
            }
        }
    }
    if open {
        out.push(Token::Word(word));
    }
    Ok(out)
}
