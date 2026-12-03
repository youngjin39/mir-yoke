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

#[derive(Clone, Copy)]
struct WordEdges {
    starts: bool,
    ends: bool,
}

impl WordEdges {
    const NONE: Self = Self::both(false);

    const fn both(word: bool) -> Self {
        Self {
            starts: word,
            ends: word,
        }
    }

    fn across_alternatives(self, other: Self) -> Self {
        Self {
            starts: self.starts && other.starts,
            ends: self.ends && other.ends,
        }
    }
}

// Each branch uses only its own immediate elements as boundary evidence.
#[derive(Default)]
struct Group {
    completed: Option<WordEdges>,
    branch: Option<WordEdges>,
    needs_word_start: bool,
}

impl Group {
    fn push(&mut self, edges: WordEdges) -> Result<(), Unsupported> {
        if self.needs_word_start && !edges.starts {
            return Err(Unsupported::AmbiguousEscape);
        }
        self.needs_word_start = false;
        self.branch = Some(WordEdges {
            starts: self.branch.map_or(edges.starts, |branch| branch.starts),
            ends: edges.ends,
        });
        Ok(())
    }

    fn boundary(&mut self) -> Result<(), Unsupported> {
        // BSD grep can also match at a record edge next to a non-word byte.
        // A word on either side rules out that case. If the previous element
        // cannot prove it, defer the check until the next element is complete.
        let left_proves = self.branch.is_some_and(|branch| branch.ends);
        self.push(WordEdges::NONE)?;
        self.needs_word_start = !left_proves;
        Ok(())
    }

    fn alternate(&mut self) -> Result<(), Unsupported> {
        self.completed = Some(self.finish_branch()?);
        self.branch = None;
        Ok(())
    }

    fn finish_branch(&self) -> Result<WordEdges, Unsupported> {
        if self.needs_word_start {
            return Err(Unsupported::AmbiguousEscape);
        }
        let branch = self.branch.ok_or(Unsupported::InvalidGrammar)?;
        Ok(self
            .completed
            .map_or(branch, |completed| completed.across_alternatives(branch)))
    }

    fn finish(self) -> Result<WordEdges, Unsupported> {
        if self.completed.is_none() && self.branch.is_none() {
            return Ok(WordEdges::NONE);
        }
        self.finish_branch()
    }
}

enum Element {
    Atom(WordEdges),
    Anchor,
    Boundary,
}

fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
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
        use Element::{Anchor, Atom, Boundary};
        use Unsupported::InvalidGrammar;

        let mut group = Group::default();
        let mut parents = Vec::new();
        while let Some(byte) = self.next() {
            let element = match byte {
                b'(' => {
                    parents.push(std::mem::take(&mut group));
                    self.output.push_str("(?:");
                    continue;
                }
                b')' => {
                    let parent = parents.pop().ok_or(InvalidGrammar)?;
                    let edges = std::mem::replace(&mut group, parent).finish()?;
                    self.output.push(')');
                    Atom(edges)
                }
                b'|' => {
                    group.alternate()?;
                    self.output.push('|');
                    continue;
                }
                b'^' | b'$' => {
                    self.output
                        .push_str(if byte == b'^' { r"\A" } else { r"\z" });
                    Anchor
                }
                b'*' | b'+' | b'?' | b'{' => return Err(InvalidGrammar),
                b'.' => {
                    self.output.push('.');
                    Atom(WordEdges::NONE)
                }
                b'[' => Atom(WordEdges::both(self.bracket()?)),
                b'\\' => self.escape()?,
                literal => {
                    self.literal(literal);
                    Atom(WordEdges::both(is_word(literal)))
                }
            };
            match element {
                Atom(edges) => group.push(self.quantify(edges)?)?,
                Anchor => group.push(WordEdges::NONE)?,
                Boundary => group.boundary()?,
            }
        }
        if !parents.is_empty() {
            return Err(InvalidGrammar);
        }
        group.finish()?;
        Ok(self.output)
    }

    fn quantify(&mut self, edges: WordEdges) -> Result<WordEdges, Unsupported> {
        let min = match self.input.first().copied() {
            Some(byte @ (b'*' | b'+' | b'?')) => {
                self.next();
                self.output.push(char::from(byte));
                u16::from(byte == b'+')
            }
            Some(b'{') => {
                self.next();
                self.interval()?
            }
            _ => 1,
        };
        Ok(if min == 0 { WordEdges::NONE } else { edges })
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

    fn escape(&mut self) -> Result<Element, Unsupported> {
        use Element::{Anchor, Atom, Boundary};

        let unproven_atom = Atom(WordEdges::NONE);

        let byte = self.next().ok_or(Unsupported::InvalidGrammar)?;
        let (translated, element) = match byte {
            b'.' | b'[' | b'\\' | b'*' | b'^' | b'$' | b'+' | b'?' | b'(' | b')' | b'|' | b'{' => {
                self.literal(byte);
                return Ok(unproven_atom);
            }
            b's' => ("[[:space:]]", unproven_atom),
            b'S' => ("[^[:space:]]", unproven_atom),
            b'w' => ("[[:alnum:]_]", Atom(WordEdges::both(true))),
            b'W' => ("[^[:alnum:]_]", unproven_atom),
            b'<' => (r"\b{start}", Anchor),
            b'>' => (r"\b{end}", Anchor),
            b'b' | b'B' if matches!(self.input.first(), Some(b'*' | b'+' | b'?' | b'{')) => {
                return Err(Unsupported::InvalidGrammar);
            }
            b'b' => (r"(?-u:\b)", Boundary),
            b'1'..=b'9' => return Err(Unsupported::Backreference),
            b'B' | b'd' | b'D' | b'A' | b'G' | b'p' | b'P' | b'Z' | b'z' => {
                return Err(Unsupported::Extension);
            }
            _ => return Err(Unsupported::AmbiguousEscape),
        };
        self.output.push_str(translated);
        Ok(element)
    }

    fn interval(&mut self) -> Result<u16, Unsupported> {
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
        Ok(min)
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

    fn bracket(&mut self) -> Result<bool, Unsupported> {
        use Unsupported::InvalidGrammar;
        self.output.push('[');
        let negated = self.consume(b'^');
        if negated {
            self.output.push('^');
        }
        let mut all_word = true;
        let mut first = true;
        loop {
            if !first && self.consume(b']') {
                self.output.push(']');
                return Ok(!negated && all_word);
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
                all_word &= (start..=end).all(is_word);
                self.literal(start);
                self.output.push('-');
                self.literal(end);
            } else {
                match member {
                    Member::Byte(byte) => {
                        all_word &= is_word(byte);
                        self.literal(byte);
                    }
                    Member::Named(name) => {
                        all_word &= matches!(
                            name,
                            "alnum" | "alpha" | "digit" | "lower" | "upper" | "xdigit"
                        );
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
