//! TOML as text, changed through its syntax tree: comments, order and unknown tables stay.
use super::document::{Edit, Node, Step};
use toml_edit::{Array, Datetime, Document, InlineTable, Item, RawString, Table, Value};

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
        Edit::Remove(path) => {
            let (last, parents) = path.split_last()?;
            let place = find(document.as_item_mut(), parents)?;
            match last {
                Step::Key(key) => place.as_table_like_mut()?.remove(key).map(|_| ())?,
                Step::Index(index) => cut(place.as_array_mut()?, *index)?,
            }
        }
    }
    let new = document.to_string();
    // A comment is always a person's, and the tree drops the one that stands at a removed key.
    if comments(&new) != comments(text) {
        return None;
    }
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
        let comma = list.trailing_comma();
        let mut trailing = blank(Some(list.trailing()));
        if let Some(last) = count.checked_sub(1).and_then(|index| list.get_mut(index)) {
            // On a line of its own when the last entry has one.
            let prefix = blank(last.decor().prefix());
            let mut lead = match prefix.rfind('\n') {
                Some(line) => prefix[line..].to_owned(),
                None if count == 1 || !prefix.is_empty() => " ".to_owned(),
                None => String::new(),
            };
            let mut behind = blank(last.decor().suffix());
            // A comment behind the last entry stays there: in front of the new one.
            let place = if comma { &mut trailing } else { &mut behind };
            if place.contains('#')
                && let Some(line) = place.rfind('\n')
            {
                if !lead.contains('\n') {
                    lead = "\n  ".to_owned();
                }
                lead.insert_str(0, &place[..line]);
                place.replace_range(..line, "");
            }
            last.decor_mut().set_suffix("");
            new.decor_mut().set_prefix(lead);
            new.decor_mut().set_suffix(behind);
        }
        list.push_formatted(new);
        list.set_trailing(trailing);
    }
    Some(())
}

fn blank(raw: Option<&RawString>) -> String {
    let text = raw.and_then(|raw| raw.as_str());
    text.unwrap_or_default().to_owned()
}

/// Takes one entry out. A comment in front of it stands behind the entry before it, so it stays.
fn cut(list: &mut Array, index: usize) -> Option<()> {
    if index >= list.len() {
        return None;
    }
    let old = list.remove(index);
    if list.is_empty() {
        list.set_trailing_comma(false);
    }
    let before = blank(old.decor().prefix());
    let behind = blank(old.decor().suffix());
    let kept = match before.rfind('\n') {
        Some(line) if before.contains('#') => &before[..line],
        _ => "",
    };
    if let Some(next) = list.get_mut(index) {
        let own = blank(next.decor().prefix());
        // The first entry of a list on one line has no blank before it.
        let own = if index == 0 && !own.contains('\n') {
            before.clone()
        } else {
            own
        };
        next.decor_mut().set_prefix(format!("{kept}{own}"));
    } else {
        let own = blank(Some(list.trailing()));
        list.set_trailing(format!("{kept}{behind}{own}"));
    }
    Some(())
}

/// Every comment of a valid document, in its order.
fn comments(text: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find(['#', '"', '\'']) {
        rest = &rest[at..];
        if rest.starts_with('#') {
            let end = rest.find('\n').unwrap_or(rest.len());
            found.push(rest[..end].trim_end());
            rest = &rest[end..];
            continue;
        }
        let quote = &rest[..1];
        let long = quote.repeat(3);
        let mark = if rest.starts_with(&long) {
            &long
        } else {
            quote
        };
        let mut at = mark.len();
        while at < rest.len() && !rest[at..].starts_with(mark) {
            let next = rest[at..].chars().next().map_or(1, char::len_utf8);
            // Only a string in double quotes has escapes.
            let escaped = quote == "\"" && rest[at..].starts_with('\\');
            at += next;
            if escaped {
                at += rest[at..].chars().next().map_or(0, char::len_utf8);
            }
        }
        at = (at + mark.len()).min(rest.len());
        // Up to two quotes can stand right before the three that end a string.
        while mark.len() == 3 && rest[at..].starts_with(quote) {
            at += 1;
        }
        rest = &rest[at..];
    }
    found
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
