//! Translate the guard's portable ASCII EREs into byte regular expressions.

use regex::bytes::{Regex, RegexBuilder};
use std::fmt::{self, Write};

const COMPILED_SIZE_LIMIT: usize = 1024 * 1024;

#[derive(Debug)]
pub struct Matcher(Regex);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Unsupported {
    NonAscii,
    CollatingClass,
    EquivalenceClass,
    Backreference,
    Extension,
    AmbiguousEscape,
    InvalidGrammar,
    IntervalTooLarge,
    SizeLimit,
}

impl fmt::Display for Unsupported {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NonAscii => "pattern contains non-ASCII text",
            Self::CollatingClass => "collating elements are unsupported",
            Self::EquivalenceClass => "equivalence classes are unsupported",
            Self::Backreference => "backreferences are unsupported",
            Self::Extension => "implementation-specific escapes are unsupported",
            Self::AmbiguousEscape => "escape has no portable ERE meaning",
            Self::InvalidGrammar => "invalid portable ERE grammar",
            Self::IntervalTooLarge => "interval bound exceeds 255",
            Self::SizeLimit => "compiled regular expression exceeds the size limit",
        })
    }
}

/// Validate and compile a single ERE for line-oriented byte matching.
pub fn compile(pattern: &str) -> Result<Matcher, Unsupported> {
    if !pattern.is_ascii() {
        return Err(Unsupported::NonAscii);
    }
    if pattern.bytes().any(|byte| matches!(byte, b'\n' | b'\0')) {
        return Err(Unsupported::InvalidGrammar);
    }
    let translated = Translator {
        input: pattern.as_bytes(),
        output: String::new(),
    }
    .translate()?;
    RegexBuilder::new(&translated)
        .unicode(false)
        .size_limit(COMPILED_SIZE_LIMIT)
        .build()
        .map(Matcher)
        .map_err(|error| match error {
            regex::Error::CompiledTooBig(_) => Unsupported::SizeLimit,
            _ => Unsupported::InvalidGrammar,
        })
}

impl Matcher {
    pub fn matches(&self, subject: &[u8]) -> bool {
        if subject.is_empty() {
            return false;
        }
        let records = subject.strip_suffix(b"\n").unwrap_or(subject);
        records
            .split(|&byte| byte == b'\n')
            .any(|record| self.0.is_match(record))
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Position {
    Start,
    Alternation,
    Atom,
    Quantified,
    Anchor,
}

enum Member<'a> {
    Byte(u8),
    Named(&'a str),
}

struct Translator<'a> {
    input: &'a [u8],
    output: String,
}

impl<'a> Translator<'a> {
    fn translate(mut self) -> Result<String, Unsupported> {
        use Position::{Alternation, Anchor, Atom, Quantified, Start};
        use Unsupported::InvalidGrammar;

        let mut position = Start;
        let mut groups = 0;
        while let Some(byte) = self.next() {
            position = match byte {
                b'(' => {
                    groups += 1;
                    self.output.push_str("(?:");
                    Start
                }
                b')' => {
                    if groups == 0 || position == Alternation {
                        return Err(InvalidGrammar);
                    }
                    groups -= 1;
                    self.output.push(')');
                    Atom
                }
                b'|' => {
                    if matches!(position, Start | Alternation) {
                        return Err(InvalidGrammar);
                    }
                    self.output.push('|');
                    Alternation
                }
                b'^' | b'$' => {
                    self.output
                        .push_str(if byte == b'^' { r"\A" } else { r"\z" });
                    Anchor
                }
                b'*' | b'+' | b'?' | b'{' => {
                    if position != Atom {
                        return Err(InvalidGrammar);
                    }
                    if byte == b'{' {
                        self.interval()?;
                    } else {
                        self.output.push(char::from(byte));
                    }
                    Quantified
                }
                b'.' => {
                    self.output.push('.');
                    Atom
                }
                b'[' => {
                    self.bracket()?;
                    Atom
                }
                b'\\' => self.escape()?,
                literal => {
                    self.literal(literal);
                    Atom
                }
            };
        }
        if groups != 0 || position == Alternation {
            return Err(InvalidGrammar);
        }
        Ok(self.output)
    }

    fn next(&mut self) -> Option<u8> {
        let (&byte, rest) = self.input.split_first()?;
        self.input = rest;
        Some(byte)
    }

    fn consume(&mut self, byte: u8) -> bool {
        if let Some(rest) = self.input.strip_prefix(&[byte]) {
            self.input = rest;
            true
        } else {
            false
        }
    }

    fn literal(&mut self, byte: u8) {
        // Hex literals keep Rust punctuation inert, including in bracket expressions.
        let _ = write!(self.output, "\\x{byte:02x}");
    }

    fn escape(&mut self) -> Result<Position, Unsupported> {
        use Position::{Anchor, Atom};

        let byte = self.next().ok_or(Unsupported::InvalidGrammar)?;
        let (translated, position) = match byte {
            b'.' | b'[' | b'\\' | b'*' | b'^' | b'$' | b'+' | b'?' | b'(' | b')' | b'|' | b'{' => {
                self.literal(byte);
                return Ok(Atom);
            }
            b's' => ("[[:space:]]", Atom),
            b'S' => ("[^[:space:]]", Atom),
            b'w' => ("[[:alnum:]_]", Atom),
            b'W' => ("[^[:alnum:]_]", Atom),
            b'<' => (r"\b{start}", Anchor),
            b'>' => (r"\b{end}", Anchor),
            // BSD grep's \b matches even at non-word record edges.
            b'b' | b'B' if matches!(self.input.first(), Some(b'*' | b'+' | b'?' | b'{')) => {
                return Err(Unsupported::InvalidGrammar);
            }
            b'1'..=b'9' => return Err(Unsupported::Backreference),
            b'b' | b'B' | b'd' | b'D' | b'A' | b'G' | b'p' | b'P' | b'Z' | b'z' => {
                return Err(Unsupported::Extension);
            }
            _ => return Err(Unsupported::AmbiguousEscape),
        };
        self.output.push_str(translated);
        Ok(position)
    }

    fn interval(&mut self) -> Result<(), Unsupported> {
        use Unsupported::InvalidGrammar;
        let min = self.bound()?.ok_or(InvalidGrammar)?;
        let comma = self.consume(b',');
        let max = if comma { self.bound()? } else { Some(min) };
        if !self.consume(b'}') || max.is_some_and(|max| max < min) {
            return Err(InvalidGrammar);
        }
        let _ = write!(self.output, "{{{min}");
        if comma {
            self.output.push(',');
            if let Some(max) = max {
                let _ = write!(self.output, "{max}");
            }
        }
        self.output.push('}');
        Ok(())
    }

    fn bound(&mut self) -> Result<Option<u16>, Unsupported> {
        let mut value = None;
        while let Some(digit @ b'0'..=b'9') = self.input.first().copied() {
            self.next();
            let bound = value.unwrap_or(0) * 10 + u16::from(digit - b'0');
            if bound > 255 {
                return Err(Unsupported::IntervalTooLarge);
            }
            value = Some(bound);
        }
        Ok(value)
    }

    fn bracket(&mut self) -> Result<(), Unsupported> {
        use Unsupported::InvalidGrammar;
        self.output.push('[');
        if self.consume(b'^') {
            self.output.push('^');
        }
        let mut first = true;
        loop {
            if !first && self.consume(b']') {
                self.output.push(']');
                return Ok(());
            }
            let member = self.member()?;
            if !first && matches!(member, Member::Byte(b'-')) && !self.input.starts_with(b"]") {
                return Err(InvalidGrammar);
            }
            first = false;
            if self.input.starts_with(b"-") && !self.input.starts_with(b"-]") {
                self.next();
                let (Member::Byte(start), Member::Byte(end)) = (member, self.member()?) else {
                    return Err(InvalidGrammar);
                };
                if end < start {
                    return Err(InvalidGrammar);
                }
                self.literal(start);
                self.output.push('-');
                self.literal(end);
            } else {
                match member {
                    Member::Byte(byte) => self.literal(byte),
                    Member::Named(name) => {
                        let _ = write!(self.output, "[:{name}:]");
                    }
                }
            }
        }
    }

    fn member(&mut self) -> Result<Member<'a>, Unsupported> {
        use Unsupported::InvalidGrammar;
        if self.input.starts_with(b"[.") {
            return Err(Unsupported::CollatingClass);
        }
        if self.input.starts_with(b"[=") {
            return Err(Unsupported::EquivalenceClass);
        }
        if let Some(tail) = self.input.strip_prefix(b"[:") {
            let end = tail
                .iter()
                .position(|&byte| byte == b':')
                .ok_or(InvalidGrammar)?;
            self.input = tail[end..].strip_prefix(b":]").ok_or(InvalidGrammar)?;
            let name = match &tail[..end] {
                b"alnum" => "alnum",
                b"alpha" => "alpha",
                b"blank" => "blank",
                b"cntrl" => "cntrl",
                b"digit" => "digit",
                b"graph" => "graph",
                b"lower" => "lower",
                b"print" => "print",
                b"punct" => "punct",
                b"space" => "space",
                b"upper" => "upper",
                b"xdigit" => "xdigit",
                _ => return Err(InvalidGrammar),
            };
            return Ok(Member::Named(name));
        }
        self.next().map(Member::Byte).ok_or(InvalidGrammar)
    }
}
