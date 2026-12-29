//! TOML as text, changed through its syntax tree: comments, order and unknown tables stay.
use super::document::{Edit, Node, Step};
use toml_edit::{Array, Datetime, Document, InlineTable, Item, Table, Value};

pub(super) fn parse(text: &str) -> Result<Node, String> {
    let document = document(text)?;
    Ok(table(document.as_table()))
}

/// A document that the syntax tree cannot give back letter by letter is not edited.
pub(super) fn is_faithful(text: &str) -> bool {
    let text = text.replace("\r\n", "\n");
    document(&text).is_ok_and(|document| document.to_string().trim_end() == text.trim_end())
}

pub(super) fn change(text: &str, edit: &Edit) -> Option<String> {
    // The tree writes LF, so a document with CRLF goes through LF and back.
    let crlf = text.contains("\r\n");
    let mut document = document(&text.replace("\r\n", "\n")).ok()?;
    match edit {
        Edit::Set(path, value) => put(document.as_item_mut(), path, value)?,
        Edit::Append(path, values) => {
            let list = find(document.as_item_mut(), path).and_then(Item::as_array_mut);
            match list {
                Some(list) => append(list, values)?,
                None => put(document.as_item_mut(), path, &Node::List(values.clone()))?,
            }
        }
    }
    let new = document.to_string();
    Some(if crlf { new.replace('\n', "\r\n") } else { new })
}

fn document(text: &str) -> Result<Document, String> {
    text.parse::<Document>().map_err(|error| {
        // The parser's own message quotes the line, so only its number is passed on.
        let line = error
            .span()
            .and_then(|span| text.get(..span.start))
            .map(|before| before.matches('\n').count() + 1);
        line.map_or_else(
            || "not valid TOML".to_owned(),
            |line| format!("not valid TOML (line {line})"),
        )
    })
}

fn table(table: &Table) -> Node {
    Node::Map(
        table
            .iter()
            .filter_map(|(key, value)| Some((key.to_owned(), item(value)?)))
            .collect(),
    )
}

fn item(item: &Item) -> Option<Node> {
    match item {
        Item::None => None,
        Item::Value(inner) => Some(value(inner)),
        Item::Table(inner) => Some(table(inner)),
        Item::ArrayOfTables(tables) => Some(Node::List(tables.iter().map(table).collect())),
    }
}

fn value(value_: &Value) -> Node {
    match value_ {
        Value::String(text) => Node::Text(text.value().clone()),
        Value::Integer(number) => Node::Integer((*number.value()).into()),
        Value::Float(number) => Node::Float(*number.value()),
        Value::Boolean(flag) => Node::Bool(*flag.value()),
        Value::Datetime(date) => Node::Date(date.value().to_string()),
        Value::Array(entries) => Node::List(entries.iter().map(value).collect()),
        Value::InlineTable(members) => Node::Map(
            members
                .iter()
                .map(|(key, inner)| (key.to_owned(), value(inner)))
                .collect(),
        ),
    }
}

fn find<'a>(root: &'a mut Item, path: &[Step]) -> Option<&'a mut Item> {
    let mut at = root;
    for step in path {
        let Step::Key(key) = step else { return None };
        at = at.as_table_like_mut()?.get_mut(key)?;
    }
    Some(at)
}

fn put(root: &mut Item, path: &[Step], new: &Node) -> Option<()> {
    let (last, parents) = path.split_last()?;
    let mut at = root;
    for step in parents {
        let Step::Key(key) = step else { return None };
        let inline = at.is_inline_table();
        let members = at.as_table_like_mut()?;
        if !members.get(key).is_some_and(Item::is_table_like) {
            let made = if inline {
                Item::Value(Value::InlineTable(InlineTable::new()))
            } else {
                // Without a header of its own as long as it holds only tables.
                let mut made = Table::new();
                made.set_implicit(true);
                Item::Table(made)
            };
            members.insert(key, made);
        }
        at = members.get_mut(key)?;
    }
    let Step::Key(key) = last else { return None };
    let inline = at.is_inline_table();
    let members = at.as_table_like_mut()?;
    if let Node::Map(entries) = new
        && entries.is_empty()
        && !inline
    {
        members.insert(key, Item::Table(Table::new()));
        return Some(());
    }
    let mut new = made(new)?;
    match members.get_mut(key) {
        // The comment behind a value belongs to its decoration and stays.
        Some(Item::Value(old)) => {
            *new.decor_mut() = old.decor().clone();
            *old = new;
        }
        _ => {
            members.insert(key, Item::Value(new));
        }
    }
    Some(())
}

fn append(list: &mut Array, values: &[Node]) -> Option<()> {
    for entry in values {
        let mut new = made(entry)?;
        let count = list.len();
        if let Some(last) = count.checked_sub(1).and_then(|index| list.get_mut(index)) {
            // On a line of its own when the last entry has one. A comment in front of that entry
            // belongs to it and is not repeated; what stood behind it now stands behind the new one.
            let prefix = last.decor().prefix().and_then(|blank| blank.as_str());
            let prefix = prefix.unwrap_or_default();
            let lead = match prefix.rfind('\n') {
                Some(line) => prefix[line..].to_owned(),
                None if count == 1 || !prefix.is_empty() => " ".to_owned(),
                None => String::new(),
            };
            let suffix = last.decor().suffix().cloned().unwrap_or_default();
            last.decor_mut().set_suffix("");
            new.decor_mut().set_prefix(lead);
            new.decor_mut().set_suffix(suffix);
        }
        list.push_formatted(new);
    }
    Some(())
}

/// TOML has no null.
fn made(node: &Node) -> Option<Value> {
    Some(match node {
        Node::Null => return None,
        Node::Bool(value) => Value::from(*value),
        Node::Integer(value) => Value::from(i64::try_from(*value).ok()?),
        Node::Float(value) => Value::from(*value),
        Node::Text(text) => Value::from(text.as_str()),
        Node::Date(text) => Value::from(text.parse::<Datetime>().ok()?),
        Node::List(entries) => {
            let mut list = Array::new();
            for entry in entries {
                list.push(made(entry)?);
            }
            Value::Array(list)
        }
        Node::Map(members) => {
            let mut map = InlineTable::new();
            for (key, value) in members {
                map.insert(key, made(value)?);
            }
            Value::InlineTable(map)
        }
    })
}
