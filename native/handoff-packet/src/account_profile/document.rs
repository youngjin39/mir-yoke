//! A settings document without its text: the common form of JSON and TOML. Maps keep their order.
use crate::digest::sha256;
use serde_json::{Value, json};

#[derive(Clone, Debug)]
pub(super) enum Node {
    Null,
    Bool(bool),
    Integer(i128),
    Float(f64),
    Text(String),
    /// A TOML date, in its own spelling.
    Date(String),
    List(Vec<Node>),
    Map(Vec<(String, Node)>),
}

/// One step into a document: a key of a map or a place in a list.
#[derive(Clone, Debug)]
pub(super) enum Step {
    Key(String),
    Index(usize),
}

/// One change of a document.
#[derive(Clone, Debug)]
pub(super) enum Edit {
    /// Puts a value at a path. Missing maps on the way are made; what is no map there is replaced.
    Set(Vec<Step>, Node),
    /// Adds entries to the end of a list, which is made when it is missing.
    Append(Vec<Step>, Vec<Node>),
    /// Takes out a member of a map or an entry of a list.
    Remove(Vec<Step>),
}

impl Node {
    pub(super) fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text(text) => Some(text),
            _ => None,
        }
    }

    pub(super) fn as_list(&self) -> Option<&[Node]> {
        match self {
            Self::List(entries) => Some(entries),
            _ => None,
        }
    }

    pub(super) fn as_map(&self) -> Option<&[(String, Node)]> {
        match self {
            Self::Map(members) => Some(members),
            _ => None,
        }
    }

    pub(super) fn get(&self, key: &str) -> Option<&Node> {
        self.as_map()?
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value)
    }

    /// The value with sorted keys. What JSON cannot hold gets a map of its own, so that a date never
    /// equals the string with the same letters.
    fn value(&self) -> Value {
        match self {
            Self::Null => Value::Null,
            Self::Bool(value) => json!(value),
            Self::Integer(value) => i64::try_from(*value)
                .map(Value::from)
                .or_else(|_| u64::try_from(*value).map(Value::from))
                .unwrap_or_else(|_| json!({"$integer": value.to_string()})),
            Self::Float(value) if value.is_finite() => json!(value),
            Self::Float(value) => json!({"$float": value.to_string()}),
            Self::Text(text) => json!(text),
            Self::Date(text) => json!({"$date": text}),
            Self::List(entries) => entries.iter().map(Self::value).collect(),
            Self::Map(members) => members
                .iter()
                .map(|(key, value)| (key.clone(), value.value()))
                .collect(),
        }
    }

    /// Equal values have equal digests, whatever the order of their keys and the spacing.
    pub(super) fn digest(&self) -> String {
        sha256(self.value().to_string().as_bytes())
    }

    pub(super) fn same(&self, other: &Self) -> bool {
        self.value() == other.value()
    }

    /// A map without members or a list without entries.
    pub(super) fn is_empty(&self) -> bool {
        match self {
            Self::Map(members) => members.is_empty(),
            Self::List(entries) => entries.is_empty(),
            _ => false,
        }
    }

    /// Lays `over` on this document: maps go down to their leaves, everything else is replaced.
    pub(super) fn overlay(&mut self, over: &Self) {
        let (Self::Map(members), Self::Map(above)) = (&mut *self, over) else {
            *self = over.clone();
            return;
        };
        for (key, value) in above {
            match members.iter_mut().find(|(name, _)| name == key) {
                Some((_, below)) => below.overlay(value),
                None => members.push((key.clone(), value.clone())),
            }
        }
    }

    /// The change that `edit` makes, without any text: the text editors are proven against it.
    pub(super) fn change(&mut self, edit: &Edit) -> Option<()> {
        match edit {
            Edit::Set(path, value) => *self.make(path)? = value.clone(),
            Edit::Append(path, values) => {
                let place = self.make(path)?;
                if let Self::List(entries) = place {
                    entries.extend(values.iter().cloned());
                } else {
                    *place = Self::List(values.clone());
                }
            }
            Edit::Remove(path) => {
                let (last, parents) = path.split_last()?;
                match (last, self.make(parents)?) {
                    (Step::Key(key), Self::Map(members)) => {
                        let index = members.iter().position(|(name, _)| name == key)?;
                        members.remove(index);
                    }
                    (Step::Index(index), Self::List(entries)) if *index < entries.len() => {
                        entries.remove(*index);
                    }
                    _ => return None,
                }
            }
        }
        Some(())
    }

    /// The place at `path`; a missing one is made as `Null`.
    fn make(&mut self, path: &[Step]) -> Option<&mut Self> {
        let mut at = self;
        for step in path {
            at = match step {
                Step::Index(index) => match at {
                    Self::List(entries) => entries.get_mut(*index)?,
                    _ => return None,
                },
                Step::Key(key) => {
                    if !matches!(at, Self::Map(_)) {
                        *at = Self::Map(Vec::new());
                    }
                    let Self::Map(members) = at else { return None };
                    let index = match members.iter().position(|(name, _)| name == key) {
                        Some(index) => index,
                        None => {
                            members.push((key.clone(), Self::Null));
                            members.len() - 1
                        }
                    };
                    &mut members.get_mut(index)?.1
                }
            };
        }
        Some(at)
    }
}

/// `value` inside one map for each key of `keys`.
pub(super) fn nested(keys: &[Step], value: Node) -> Option<Node> {
    keys.iter().rev().try_fold(value, |inner, step| match step {
        Step::Key(key) => Some(Node::Map(vec![(key.clone(), inner)])),
        Step::Index(_) => None,
    })
}

/// A key path as it is printed: bare keys with dots, every other key in quotes.
pub(super) fn shown(path: &[String]) -> String {
    let bare = |key: &str| {
        !key.is_empty()
            && key
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    };
    let parts: Vec<_> = path
        .iter()
        .map(|key| {
            if bare(key) {
                key.clone()
            } else {
                Value::from(key.as_str()).to_string()
            }
        })
        .collect();
    parts.join(".")
}
