//! The YAML encoding of a template file (`docs/design-template-files.md`,
//! section 6).
//!
//! The reader takes the events of `saphyr-parser` in a loop with its own
//! stack (no recursion), and builds a [`Node`]. It refuses each anchor, alias
//! and tag, a key that occurs two times, a key that is not a text, and a
//! second document. So a small file cannot expand to a large value. A plain
//! scalar follows the core schema of YAML 1.2.
//!
//! The writer writes a [`Node`] in block style: a text with line feeds as a
//! literal block when a block can hold it, each other text double-quoted.

use std::borrow::Cow;
use std::collections::HashSet;

use saphyr_parser::{Event, Marker, ParseOptions, Parser, ScalarStyle};
use serde_json::Number;

use super::node::Node;
use super::{FileError, Format, Lines, Position};

/// The most block collections that may be open at one time.
pub const MAX_BLOCK_DEPTH: usize = 16;

/// The most events of one file.
pub const MAX_EVENTS: usize = 20_000;

/// An open collection of the reader.
///
/// `path` is the path of the collection for the positions of its children,
/// or `None` under a long path ([`super::recorded_parent`]).
enum Frame {
    Seq {
        path: Option<String>,
        items: Vec<Node>,
    },
    Map {
        path: Option<String>,
        entries: Vec<(String, Node)>,
        /// The keys of `entries`, for the duplicate check.
        names: HashSet<String>,
        /// The key that waits for its value.
        key: Option<String>,
    },
}

/// The path of the item `index` of a list at `path`, when `path` is
/// recorded.
fn item_path(path: Option<&str>, index: usize) -> Option<String> {
    path.map(|path| format!("{path}[{index}]"))
}

/// The path of the key `key` of a table at `path`, when `path` is recorded.
fn key_path(path: Option<&str>, key: &str) -> Option<String> {
    path.map(|path| super::child_path(path, key))
}

/// The position of a marker of the parser (its line is 1-based, its column
/// 0-based).
fn position(mark: &Marker) -> Position {
    Position {
        line: mark.line(),
        column: mark.col().saturating_add(1),
    }
}

/// A refused form at `mark`. The text names the form, never the text of the
/// file.
fn refused(mark: &Marker, reason: &str) -> FileError {
    FileError::Form {
        position: Some(position(mark)),
        reason: reason.to_owned(),
    }
}

/// Reads a YAML template file. Returns the value and the line of each key.
///
/// # Errors
///
/// Returns a [`FileError`] for a parse error, a refused form or an empty
/// file.
pub fn read(text: &str) -> Result<(Node, Lines), FileError> {
    let options = ParseOptions::default().max_block_depth(MAX_BLOCK_DEPTH);
    let mut parser = Parser::new_from_str_with_options(text, options);
    let mut stack: Vec<Frame> = Vec::new();
    let mut lines = Lines::new();
    let mut root: Option<Node> = None;
    let mut documents = 0_usize;
    let mut events = 0_usize;
    while let Some(next) = parser.next_event() {
        let (event, span) = match next {
            Ok(pair) => pair,
            Err(error) => {
                tracing::debug!(reason = error.info(), "a YAML template file does not parse");
                return Err(FileError::Syntax {
                    format: Format::Yaml,
                    position: Some(position(error.marker())),
                });
            }
        };
        events += 1;
        if events > MAX_EVENTS {
            return Err(refused(
                &span.start,
                "the file has too many values; the limit is 20000 YAML events",
            ));
        }
        let mark = span.start;
        let (anchor, tag) = match &event {
            Event::Scalar(_, _, anchor, tag)
            | Event::SequenceStart(anchor, tag)
            | Event::MappingStart(anchor, tag) => (*anchor, tag.is_some()),
            _ => (0, false),
        };
        if anchor > 0 {
            return Err(refused(
                &mark,
                "the file has an anchor (&); anchors and aliases are not permitted",
            ));
        }
        if tag {
            return Err(refused(
                &mark,
                "the file has a tag (!); tags are not permitted",
            ));
        }
        let value = match event {
            Event::Nothing | Event::StreamStart | Event::StreamEnd | Event::DocumentEnd => {
                continue;
            }
            Event::DocumentStart(_) => {
                documents += 1;
                if documents > 1 {
                    return Err(refused(&mark, "the file has more than one YAML document"));
                }
                continue;
            }
            Event::Alias(_) => {
                return Err(refused(
                    &mark,
                    "the file has an alias (*); anchors and aliases are not permitted",
                ));
            }
            Event::SequenceStart(..) | Event::MappingStart(..) => {
                let path = match stack.last_mut() {
                    None => Some(String::new()),
                    Some(Frame::Seq { path, items }) => {
                        let child = item_path(path.as_deref(), items.len());
                        if let Some(child) = &child {
                            lines.insert(child.clone(), position(&mark));
                        }
                        child
                    }
                    Some(Frame::Map { key: None, .. }) => {
                        return Err(refused(&mark, "a key is a list or a table; use a text"));
                    }
                    Some(Frame::Map {
                        path,
                        key: Some(key),
                        ..
                    }) => key_path(path.as_deref(), key),
                };
                let path = path.filter(|path| super::recorded_parent(path).is_some());
                stack.push(if matches!(event, Event::SequenceStart(..)) {
                    Frame::Seq {
                        path,
                        items: Vec::new(),
                    }
                } else {
                    Frame::Map {
                        path,
                        entries: Vec::new(),
                        names: HashSet::new(),
                        key: None,
                    }
                });
                continue;
            }
            Event::SequenceEnd => match stack.pop() {
                Some(Frame::Seq { items, .. }) => Node::Array(items),
                _ => return Err(refused(&mark, "the YAML structure is not complete")),
            },
            Event::MappingEnd => match stack.pop() {
                Some(Frame::Map {
                    entries, key: None, ..
                }) => Node::Object(entries),
                _ => return Err(refused(&mark, "the YAML structure is not complete")),
            },
            Event::Scalar(text, style, ..) => {
                if let Some(Frame::Map {
                    path,
                    names,
                    key: key @ None,
                    ..
                }) = stack.last_mut()
                {
                    let name = text.into_owned();
                    if !names.insert(name.clone()) {
                        return Err(refused(&mark, super::node::DUPLICATE_KEY));
                    }
                    if let Some(child) = key_path(path.as_deref(), &name) {
                        lines.insert(child, position(&mark));
                    }
                    *key = Some(name);
                    continue;
                }
                if let Some(Frame::Seq { path, items }) = stack.last()
                    && let Some(child) = item_path(path.as_deref(), items.len())
                {
                    lines.insert(child, position(&mark));
                }
                scalar(text, style).map_err(|reason| refused(&mark, reason))?
            }
        };
        match stack.last_mut() {
            None => root = Some(value),
            Some(Frame::Seq { items, .. }) => items.push(value),
            Some(Frame::Map { entries, key, .. }) => {
                if let Some(name) = key.take() {
                    entries.push((name, value));
                }
            }
        }
    }
    root.map(|node| (node, lines)).ok_or(FileError::Empty)
}

/// The value of a scalar (the core schema of YAML 1.2). A quoted scalar and
/// a block scalar are text.
fn scalar(text: Cow<'_, str>, style: ScalarStyle) -> Result<Node, &'static str> {
    if style != ScalarStyle::Plain {
        return Ok(Node::String(text.into_owned()));
    }
    let plain = text.as_ref();
    match plain {
        "" | "~" | "null" | "Null" | "NULL" => return Ok(Node::Null),
        "true" | "True" | "TRUE" => return Ok(Node::Bool(true)),
        "false" | "False" | "FALSE" => return Ok(Node::Bool(false)),
        _ => {}
    }
    if let Some(number) = integer(plain) {
        return Ok(Node::Number(number));
    }
    if is_special_float(plain) {
        return Err("the file has an infinite number or not-a-number (.inf, .nan)");
    }
    if is_float(plain) {
        return plain
            .parse::<f64>()
            .ok()
            .and_then(Number::from_f64)
            .map(Node::Number)
            .ok_or("the file has a number that is not finite");
    }
    Ok(Node::String(text.into_owned()))
}

/// A decimal, octal (`0o`) or hex (`0x`) integer of the core schema.
fn integer(text: &str) -> Option<Number> {
    if let Some(octal) = text.strip_prefix("0o") {
        return u64::from_str_radix(octal, 8).ok().map(Number::from);
    }
    if let Some(hex) = text.strip_prefix("0x") {
        return u64::from_str_radix(hex, 16).ok().map(Number::from);
    }
    let digits = text.strip_prefix(['-', '+']).unwrap_or(text);
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    if text.starts_with('-') {
        text.parse::<i64>().ok().map(Number::from)
    } else {
        digits.parse::<u64>().ok().map(Number::from)
    }
}

/// `.inf`, `-.inf`, `.nan` and their forms.
fn is_special_float(text: &str) -> bool {
    let unsigned = text.strip_prefix(['-', '+']).unwrap_or(text);
    matches!(unsigned, ".inf" | ".Inf" | ".INF") || matches!(text, ".nan" | ".NaN" | ".NAN")
}

/// A float of the core schema:
/// `[-+]?(\.[0-9]+|[0-9]+(\.[0-9]*)?)([eE][-+]?[0-9]+)?`.
fn is_float(text: &str) -> bool {
    let rest = text.strip_prefix(['-', '+']).unwrap_or(text);
    let (mantissa, exponent) = match rest.find(['e', 'E']) {
        Some(index) => (&rest[..index], Some(&rest[index + 1..])),
        None => (rest, None),
    };
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    let mantissa_ok = match mantissa.split_once('.') {
        Some(("", fraction)) => digits(fraction),
        Some((whole, fraction)) => {
            digits(whole) && (fraction.is_empty() || fraction.bytes().all(|b| b.is_ascii_digit()))
        }
        None => digits(mantissa),
    };
    let exponent_ok =
        exponent.is_none_or(|part| digits(part.strip_prefix(['-', '+']).unwrap_or(part)));
    mantissa_ok && exponent_ok
}

/// Writes `node` (an object) as a YAML document, with `comment` as the first
/// line.
pub fn write(node: &Node, comment: &str) -> String {
    let mut out = String::new();
    out.push_str("# ");
    out.push_str(comment);
    out.push('\n');
    if let Node::Object(entries) = node {
        write_entries(&mut out, entries, 0, None);
    } else {
        write_inline(&mut out, node);
        out.push('\n');
    }
    out
}

/// Writes the entries of a table at `indent`. `first`: the text before the
/// first key, in place of its indent (the `- ` of a list item).
fn write_entries(out: &mut String, entries: &[(String, Node)], indent: usize, first: Option<&str>) {
    for (index, (key, value)) in entries.iter().enumerate() {
        match (index, first) {
            (0, Some(prefix)) => out.push_str(prefix),
            _ => push_indent(out, indent),
        }
        write_key(out, key);
        out.push(':');
        write_value(out, value, indent);
    }
}

/// Writes the value of a key at `indent`, after the colon.
fn write_value(out: &mut String, value: &Node, indent: usize) {
    match value {
        Node::Object(entries) if !entries.is_empty() => {
            out.push('\n');
            write_entries(out, entries, indent + 2, None);
        }
        Node::Array(items) if !items.is_empty() => {
            out.push('\n');
            for item in items {
                match item {
                    Node::Object(entries) if !entries.is_empty() => {
                        let prefix = format!("{}- ", " ".repeat(indent + 2));
                        write_entries(out, entries, indent + 4, Some(&prefix));
                    }
                    other => {
                        push_indent(out, indent + 2);
                        out.push('-');
                        write_value(out, other, indent + 2);
                    }
                }
            }
        }
        Node::String(text) if block_fits(text) => {
            write_block(out, text, indent + 2);
        }
        other => {
            out.push(' ');
            write_inline(out, other);
            out.push('\n');
        }
    }
}

/// Writes a scalar, an empty list or an empty table on one line.
fn write_inline(out: &mut String, node: &Node) {
    match node {
        Node::Null => out.push_str("null"),
        Node::Bool(true) => out.push_str("true"),
        Node::Bool(false) => out.push_str("false"),
        Node::Number(number) => out.push_str(&number.to_string()),
        Node::String(text) if is_plain_text(text) => out.push_str(text),
        Node::String(text) => write_quoted(out, text),
        Node::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                write_inline(out, item);
            }
            out.push(']');
        }
        Node::Object(entries) => {
            out.push('{');
            for (index, (key, value)) in entries.iter().enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                write_key(out, key);
                out.push_str(": ");
                write_inline(out, value);
            }
            out.push('}');
        }
    }
}

fn push_indent(out: &mut String, indent: usize) {
    out.extend(std::iter::repeat_n(' ', indent));
}

/// A key: plain when it is a plain word, else double-quoted.
fn write_key(out: &mut String, key: &str) {
    let mut chars = key.chars();
    let plain = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !is_reserved_word(key);
    if plain {
        out.push_str(key);
    } else {
        write_quoted(out, key);
    }
}

/// The words that a YAML reader (also of YAML 1.1) can read as another
/// type than text.
fn is_reserved_word(text: &str) -> bool {
    matches!(
        text.to_ascii_lowercase().as_str(),
        "y" | "n" | "yes" | "no" | "on" | "off" | "true" | "false" | "null" | "~"
    )
}

/// A text that can be written with no quotes: a letter, then letters,
/// digits, `_`, `.`, `/` and `-`, and not a reserved word.
fn is_plain_text(text: &str) -> bool {
    let mut chars = text.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '/' | '-'))
        && !is_reserved_word(text)
}

/// A character that YAML can hold as it is in a quoted or block text.
fn is_printable(c: char) -> bool {
    matches!(c, '\t' | '\n' | ' '..='~' | '\u{A0}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}' | '\u{10000}'..)
        && !matches!(c, '\u{2028}' | '\u{2029}' | '\u{FEFF}')
}

/// Writes `text` double-quoted. Each character that YAML cannot hold as it
/// is gets an escape.
fn write_quoted(out: &mut String, text: &str) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c if c != '\t' && c != '\n' && is_printable(c) => out.push(c),
            c if u32::from(c) <= 0xFFFF => out.push_str(&format!("\\u{:04X}", u32::from(c))),
            c => out.push_str(&format!("\\U{:08X}", u32::from(c))),
        }
    }
    out.push('"');
}

/// True when a literal block holds `text` exactly: it has a line feed and a
/// line that is not empty, each character is printable and not a tab, and
/// no line has only spaces.
fn block_fits(text: &str) -> bool {
    text.contains('\n')
        && !text.trim_matches('\n').is_empty()
        && text.chars().all(|c| c != '\t' && is_printable(c))
        && text
            .split('\n')
            .all(|line| line.is_empty() || !line.chars().all(|c| c == ' '))
}

/// Writes `text` as a literal block, each line at `indent`.
fn write_block(out: &mut String, text: &str, indent: usize) {
    let trailing = text.len() - text.trim_end_matches('\n').len();
    let chomp = match trailing {
        0 => "-",
        1 => "",
        _ => "+",
    };
    let first = text.split('\n').find(|line| !line.is_empty()).unwrap_or("");
    let indicator = if first.starts_with(' ') { "2" } else { "" };
    out.push_str(" |");
    out.push_str(indicator);
    out.push_str(chomp);
    out.push('\n');
    let body = if trailing > 0 {
        &text[..text.len() - 1]
    } else {
        text
    };
    for line in body.split('\n') {
        if !line.is_empty() {
            push_indent(out, indent);
            out.push_str(line);
        }
        out.push('\n');
    }
}
