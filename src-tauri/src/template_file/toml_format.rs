//! The TOML encoding of a template file (`docs/design-template-files.md`,
//! section 4). The crate `toml` reads and writes the text. A second parse
//! (`DeTable::parse`) gives the line of each key.

use toml::de::{DeTable, DeValue};

use super::node::Node;
use super::{FileError, Format, Lines, Position, child_path};

/// The line and the column of the byte `offset` of `text`.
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
/// [`FileError::Form`] for a date (a template file has none).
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
    let mut lines = Lines::new();
    record_table(text, spanned.get_ref(), "", &mut lines);
    let node = from_table(&table, "", &lines)?;
    Ok((node, lines))
}

/// Records the position of each key of `table` and of its children.
fn record_table(text: &str, table: &DeTable<'_>, path: &str, lines: &mut Lines) {
    for (key, value) in table {
        let child = child_path(path, key.get_ref());
        lines.insert(child.clone(), position_of(text, key.span().start));
        record_value(text, value.get_ref(), &child, lines);
    }
}

fn record_value(text: &str, value: &DeValue<'_>, path: &str, lines: &mut Lines) {
    match value {
        DeValue::Table(table) => record_table(text, table, path, lines),
        DeValue::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                let child = format!("{path}[{index}]");
                lines.insert(child.clone(), position_of(text, item.span().start));
                record_value(text, item.get_ref(), &child, lines);
            }
        }
        _ => {}
    }
}

fn from_table(table: &toml::Table, path: &str, lines: &Lines) -> Result<Node, FileError> {
    table
        .iter()
        .map(|(key, value)| {
            let child = child_path(path, key);
            from_value(value, &child, lines).map(|node| (key.clone(), node))
        })
        .collect::<Result<Vec<_>, _>>()
        .map(Node::Object)
}

fn from_value(value: &toml::Value, path: &str, lines: &Lines) -> Result<Node, FileError> {
    Ok(match value {
        toml::Value::String(text) => Node::String(text.clone()),
        toml::Value::Integer(number) => Node::Number((*number).into()),
        toml::Value::Float(number) => serde_json::Number::from_f64(*number)
            .map(Node::Number)
            .ok_or_else(|| FileError::Form {
                position: lines.get(path).copied(),
                reason: format!("the field \"{path}\" has a number that is not finite"),
            })?,
        toml::Value::Boolean(flag) => Node::Bool(*flag),
        toml::Value::Datetime(_) => {
            return Err(FileError::Form {
                position: lines.get(path).copied(),
                reason: format!("the field \"{path}\" has a date; a template file has no date"),
            });
        }
        toml::Value::Array(items) => Node::Array(
            items
                .iter()
                .enumerate()
                .map(|(index, item)| from_value(item, &format!("{path}[{index}]"), lines))
                .collect::<Result<_, _>>()?,
        ),
        toml::Value::Table(table) => from_table(table, path, lines)?,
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
