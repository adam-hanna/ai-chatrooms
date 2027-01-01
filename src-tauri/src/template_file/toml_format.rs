//! The TOML encoding of a template file (`docs/design-template-files.md`,
//! section 4). The crate `toml` reads and writes the text. A second parse
//! (`DeTable::parse`) gives the line of each key.

use toml::de::{DeTable, DeValue};

use super::node::Node;
use super::{FileError, Format, Lines, Position, child_path, echo_path, recorded_parent};

/// The line and the column of the byte `offset` of `text`. For one place
/// only (an error): [`record_positions`] finds many in one pass.
pub fn position_of(text: &str, offset: usize) -> Position {
    let before = text.get(..offset).unwrap_or(text);
    let line = before.matches('\n').count() + 1;
    let start = before.rfind('\n').map_or(0, |index| index + 1);
    Position {
        line,
        column: before[start..].chars().count() + 1,
    }
}

/// Reads a TOML template file. Returns the value and the line of each key.
///
/// # Errors
///
/// Returns [`FileError::Syntax`] when the text is not valid TOML, and
/// [`FileError::Form`] for a date or a number that is not finite (a
/// template file has none).
pub fn read(text: &str) -> Result<(Node, Lines), FileError> {
    let syntax = |error: toml::de::Error| {
        tracing::debug!(
            reason = error.message(),
            "a TOML template file does not parse"
        );
        FileError::Syntax {
            format: Format::Toml,
            position: error.span().map(|span| position_of(text, span.start)),
        }
    };
    let table: toml::Table = toml::from_str(text).map_err(syntax)?;
    let spanned = DeTable::parse(text).map_err(syntax)?;
    let mut offsets = Vec::new();
    record_table(spanned.get_ref(), Some(""), &mut offsets);
    let lines = record_positions(text, offsets);
    let mut path = Vec::new();
    let node = from_table(&table, &mut path, &lines)?;
    Ok((node, lines))
}

/// The position of each `(path, byte offset)`, in one pass over `text`
/// (section 8: the cost grows with the size of the file).
fn record_positions(text: &str, mut offsets: Vec<(String, usize)>) -> Lines {
    offsets.sort_by_key(|(_, offset)| *offset);
    let mut lines = Lines::with_capacity(offsets.len());
    let mut wanted = offsets.into_iter().peekable();
    let mut position = Position { line: 1, column: 1 };
    for (index, c) in text.char_indices() {
        while let Some((path, _)) = wanted.next_if(|(_, offset)| *offset <= index) {
            lines.insert(path, position);
        }
        if wanted.peek().is_none() {
            return lines;
        }
        if c == '\n' {
            position = Position {
                line: position.line + 1,
                column: 1,
            };
        } else {
            position.column += 1;
        }
    }
    for (path, _) in wanted {
        lines.insert(path, position);
    }
    lines
}

/// Records the byte offset of each key of `table` and of its children. A
/// path that [`recorded_parent`] refuses gets no positions below it.
fn record_table(table: &DeTable<'_>, path: Option<&str>, offsets: &mut Vec<(String, usize)>) {
    let Some(path) = path else {
        return;
    };
    for (key, value) in table {
        let child = child_path(path, key.get_ref());
        offsets.push((child.clone(), key.span().start));
        record_value(value.get_ref(), recorded_parent(&child), offsets);
    }
}

fn record_value(value: &DeValue<'_>, path: Option<&str>, offsets: &mut Vec<(String, usize)>) {
    let Some(path) = path else {
        return;
    };
    match value {
        DeValue::Table(table) => record_table(table, Some(path), offsets),
        DeValue::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                let child = format!("{path}[{index}]");
                offsets.push((child.clone(), item.span().start));
                record_value(item.get_ref(), recorded_parent(&child), offsets);
            }
        }
        _ => {}
    }
}

/// One part of the path of a value: the path is written only for an error,
/// so that its cost does not grow with the count of keys under a long key.
enum Part<'a> {
    Key(&'a str),
    Index(usize),
}

fn path_text(parts: &[Part<'_>]) -> String {
    let mut out = String::new();
    for part in parts {
        match part {
            Part::Key(key) => out = child_path(&out, key),
            Part::Index(index) => out.push_str(&format!("[{index}]")),
        }
    }
    out
}

/// A refused value at `parts`: the text names the field, cut and escaped
/// ([`echo_path`]), never the value.
fn refused(parts: &[Part<'_>], lines: &Lines, what: &str) -> FileError {
    let path = path_text(parts);
    FileError::Form {
        position: lines.get(&path).copied(),
        reason: format!("the field \"{}\" has {what}", echo_path(&path)),
    }
}

fn from_table<'a>(
    table: &'a toml::Table,
    parts: &mut Vec<Part<'a>>,
    lines: &Lines,
) -> Result<Node, FileError> {
    let mut entries = Vec::with_capacity(table.len());
    for (key, value) in table {
        parts.push(Part::Key(key));
        let node = from_value(value, parts, lines);
        parts.pop();
        entries.push((key.clone(), node?));
    }
    Ok(Node::Object(entries))
}

fn from_value<'a>(
    value: &'a toml::Value,
    parts: &mut Vec<Part<'a>>,
    lines: &Lines,
) -> Result<Node, FileError> {
    Ok(match value {
        toml::Value::String(text) => Node::String(text.clone()),
        toml::Value::Integer(number) => Node::Number((*number).into()),
        toml::Value::Float(number) => serde_json::Number::from_f64(*number)
            .map(Node::Number)
            .ok_or_else(|| refused(parts, lines, "a number that is not finite"))?,
        toml::Value::Boolean(flag) => Node::Bool(*flag),
        toml::Value::Datetime(_) => {
            return Err(refused(parts, lines, "a date; a template file has no date"));
        }
        toml::Value::Array(items) => {
            let mut nodes = Vec::with_capacity(items.len());
            for (index, item) in items.iter().enumerate() {
                parts.push(Part::Index(index));
                let node = from_value(item, parts, lines);
                parts.pop();
                nodes.push(node?);
            }
            Node::Array(nodes)
        }
        toml::Value::Table(table) => from_table(table, parts, lines)?,
    })
}

/// Writes `node` (an object with no `null`) as TOML, with `comment` as the
/// first line. The writer of `toml` puts the plain values of each table
/// before its tables, as TOML needs.
///
/// # Errors
///
/// Returns the text of the error of the writer.
pub fn write(node: &Node, comment: &str) -> Result<String, String> {
    let body = toml::to_string_pretty(node).map_err(|error| error.to_string())?;
    Ok(format!("# {comment}\n{body}"))
}
