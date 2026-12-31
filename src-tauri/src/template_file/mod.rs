//! Template files: the import and the export of a room template as a file
//! in JSON, TOML or YAML (`docs/design-template-files.md`; issue #665).
//!
//! The schema is the JSON of `NewRoom` with two more keys of the file root,
//! `version` and `templateName` ([`schema`]). The read checks the file and
//! returns only the fields that it gives: the wizard fills each absent field
//! (section 5). The read changes nothing in the database. Only Start makes a
//! room, through `create_room` and its checks.
//!
//! Never in a file (section 10): the trust of a repository, an "Always
//! allow" rule, the switch "Use my API key", an adopted session, a session
//! ID and a token. `NewRoom` has no field for them, so each is an unknown
//! field.
//!
//! This module knows no provider (`tests/architecture.rs`), and the core
//! opens each panel itself ([`OpenPanel`], [`SavePanel`]): no command takes a
//! path from the UI (`docs/design-m4.md`, sections 2 and 6.5).

mod json;
pub mod node;
pub mod schema;
mod toml_format;
pub mod yaml;

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use serde_json::Value;
use tokio::io::AsyncWriteExt;

use crate::model::{NewRoom, TemplateFile};
use crate::process::platform;
use node::Node;

/// The value of the key `version` that this app reads and writes.
pub const FILE_VERSION: u64 = 1;

/// The most bytes of a template file (section 8).
pub const MAX_FILE_BYTES: usize = 1024 * 1024;

/// The most characters of `templateName`.
pub const MAX_TEMPLATE_NAME_CHARS: usize = 200;

/// The most characters of an unknown key in an error.
const MAX_ECHOED_KEY_CHARS: usize = 64;

/// The key of the file version.
pub const VERSION_KEY: &str = "version";

/// The key of the template name.
pub const TEMPLATE_NAME_KEY: &str = "templateName";

/// The first line of an exported TOML or YAML file.
const COMMENT: &str = "A room template (file format version 1).";

/// The start of the name of the temporary file of an export
/// (`.aichatrooms-template.<16 hex digits>.part`, in the folder of the
/// target).
pub const TEMP_PREFIX: &str = ".aichatrooms-template.";

/// The extensions of the open panel, with no dot.
pub const EXTENSIONS: &[&str] = &["json", "toml", "yaml", "yml"];

/// An encoding of a template file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Format {
    Json,
    Toml,
    Yaml,
}

impl Format {
    /// Each encoding.
    pub const ALL: &'static [Format] = &[Format::Json, Format::Toml, Format::Yaml];

    /// The encoding of the extension of `path`, in any case.
    ///
    /// # Errors
    ///
    /// [`FileError::UnknownExtension`] for another extension or none.
    pub fn of_path(path: &Path) -> Result<Format, FileError> {
        let extension = path
            .extension()
            .and_then(|extension| extension.to_str())
            .map(str::to_ascii_lowercase);
        match extension.as_deref() {
            Some("json") => Ok(Format::Json),
            Some("toml") => Ok(Format::Toml),
            Some("yaml" | "yml") => Ok(Format::Yaml),
            _ => Err(FileError::UnknownExtension),
        }
    }

    /// The extension of a new file, with no dot.
    pub fn extension(self) -> &'static str {
        match self {
            Format::Json => "json",
            Format::Toml => "toml",
            Format::Yaml => "yaml",
        }
    }

    /// The name of the encoding for a user.
    pub fn name(self) -> &'static str {
        match self {
            Format::Json => "JSON",
            Format::Toml => "TOML",
            Format::Yaml => "YAML",
        }
    }
}

/// A place in a file: the line and the column, both from 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Position {
    pub line: usize,
    pub column: usize,
}

/// The position of each key of a file, by its path (for example
/// `agents[1].effort`). JSON gives none.
pub type Lines = HashMap<String, Position>;

/// The path of the child `key` of `path`: `key` at the root, else
/// `path.key`.
pub fn child_path(path: &str, key: &str) -> String {
    if path.is_empty() {
        key.to_owned()
    } else {
        format!("{path}.{key}")
    }
}

/// An error of a template file. The text names the line and the field where
/// the format gives them, and holds no value of the file: only the name of
/// an unknown key, cut and escaped (section 9).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileError {
    TooLarge,
    NotText,
    UnknownExtension,
    Empty,
    /// The text is not valid in its encoding. The text of the parser is
    /// only in the debug log: it can quote the file.
    Syntax {
        format: Format,
        position: Option<Position>,
    },
    /// A form that the file layer refuses: a YAML anchor, alias or tag, a key
    /// that occurs two times, a root that is not a table.
    Form {
        position: Option<Position>,
        reason: String,
    },
    /// A key that the schema does not have, or that a file may not have.
    UnknownField {
        field: String,
        position: Option<Position>,
        refused: bool,
    },
    /// A wrong value: `reason` is the expected value.
    Field {
        field: String,
        position: Option<Position>,
        reason: String,
    },
    /// A check of the hub refused the room (the text of the hub).
    Check(String),
    /// The file could not be read or written: the kind of the I/O error.
    Io(String),
    /// The panel failed.
    Panel(String),
}

impl FileError {
    /// An unknown field at `path`.
    pub fn unknown(path: &str, lines: &Lines, refused: bool) -> FileError {
        FileError::UnknownField {
            field: echo_path(path),
            position: position_of(path, lines),
            refused,
        }
    }

    /// A wrong value at `path`.
    pub fn field(path: &str, lines: &Lines, reason: String) -> FileError {
        FileError::Field {
            field: echo_path(path),
            position: position_of(path, lines),
            reason,
        }
    }
}

/// The position of `path`, or of the nearest parent with one.
fn position_of(path: &str, lines: &Lines) -> Option<Position> {
    let mut current = path;
    loop {
        if let Some(found) = lines.get(current) {
            return Some(*found);
        }
        let cut = current.rfind(['.', '['])?;
        current = &current[..cut];
    }
}

/// A path for an error: each part cut to [`MAX_ECHOED_KEY_CHARS`]
/// characters, and each control character escaped.
fn echo_path(path: &str) -> String {
    path.split('.')
        .map(|part| {
            let mut text: String = part
                .chars()
                .take(MAX_ECHOED_KEY_CHARS)
                .flat_map(char::escape_default)
                .collect();
            if part.chars().count() > MAX_ECHOED_KEY_CHARS {
                text.push('…');
            }
            text
        })
        .collect::<Vec<_>>()
        .join(".")
}

fn at(position: Option<Position>) -> String {
    match position {
        Some(Position { line, column }) => format!("line {line}, column {column}: "),
        None => String::new(),
    }
}

fn at_line(position: Option<Position>) -> String {
    match position {
        Some(Position { line, .. }) => format!("line {line}, "),
        None => String::new(),
    }
}

impl fmt::Display for FileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FileError::TooLarge => write!(
                f,
                "the file has more than 1 MiB; a template file has at most {MAX_FILE_BYTES} bytes"
            ),
            FileError::NotText => f.write_str("the file is not UTF-8 text"),
            FileError::UnknownExtension => {
                f.write_str("the file name must end in .json, .toml, .yaml or .yml")
            }
            FileError::Empty => f.write_str("the file is empty"),
            FileError::Syntax { format, position } => {
                write!(
                    f,
                    "{}the file is not valid {}",
                    at(*position),
                    format.name()
                )
            }
            FileError::Form { position, reason } => write!(f, "{}{reason}", at(*position)),
            FileError::UnknownField {
                field,
                position,
                refused: false,
            } => write!(
                f,
                "{}unknown field \"{field}\"; the reference page of the file format names each \
                 field",
                at_line(*position)
            ),
            FileError::UnknownField {
                field,
                position,
                refused: true,
            } => write!(
                f,
                "{}the field \"{field}\" is not permitted in a file; name the moderator in the \
                 field \"moderator\"",
                at_line(*position)
            ),
            FileError::Field {
                field,
                position,
                reason,
            } => write!(
                f,
                "{}field \"{field}\": expected {reason}",
                at_line(*position)
            ),
            FileError::Check(text) => f.write_str(text),
            FileError::Io(kind) => write!(f, "the file could not be read or written: {kind}"),
            FileError::Panel(text) => write!(f, "the file panel failed: {text}"),
        }
    }
}

impl std::error::Error for FileError {}

/// The result of a read: the template name, the given fields, and the room
/// over the skeleton.
#[derive(Debug, Clone, PartialEq)]
pub struct ReadFile {
    pub template_name: Option<String>,
    /// The fields that the file gives, checked: the `room` of
    /// [`TemplateFile`].
    pub given: Value,
    /// The room with an empty value in each absent field (not the values
    /// of the wizard). It equals the file only for a file that gives each
    /// field, such as the full example (the tests).
    pub room: NewRoom,
}

impl ReadFile {
    /// The answer of `import_template_file`.
    pub fn into_template_file(self, file_name: String) -> TemplateFile {
        TemplateFile {
            file_name,
            template_name: self.template_name,
            room: self.given,
        }
    }
}

/// Reads and checks a template file (sections 3 to 9). `folder` is the
/// folder of the file: a relative repository path is relative to it.
///
/// # Errors
///
/// Returns a [`FileError`].
pub fn read(bytes: &[u8], format: Format, folder: &Path) -> Result<ReadFile, FileError> {
    if bytes.len() > MAX_FILE_BYTES {
        return Err(FileError::TooLarge);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| FileError::NotText)?;
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    if text.trim().is_empty() {
        return Err(FileError::Empty);
    }
    let (node, lines) = match format {
        Format::Json => (json::read(text)?, Lines::new()),
        Format::Toml => toml_format::read(text)?,
        Format::Yaml => yaml::read(text)?,
    };
    let Node::Object(_) = node else {
        return Err(FileError::Form {
            position: None,
            reason: "the file is not one table of fields".to_owned(),
        });
    };
    let mut given = node.to_value();
    let root = given.as_object_mut().ok_or(FileError::Empty)?;
    match root.remove(VERSION_KEY) {
        None => {}
        Some(Value::Number(number)) if number.as_u64() == Some(FILE_VERSION) => {}
        Some(Value::Number(_)) => {
            return Err(FileError::field(
                VERSION_KEY,
                &lines,
                format!("{FILE_VERSION}; this app reads version {FILE_VERSION} of the format"),
            ));
        }
        Some(_) => {
            return Err(FileError::field(
                VERSION_KEY,
                &lines,
                format!("the whole number {FILE_VERSION}"),
            ));
        }
    }
    let template_name = match root.remove(TEMPLATE_NAME_KEY) {
        None | Some(Value::Null) => None,
        Some(Value::String(name)) if name.chars().count() <= MAX_TEMPLATE_NAME_CHARS => Some(name),
        Some(Value::String(_)) => {
            return Err(FileError::field(
                TEMPLATE_NAME_KEY,
                &lines,
                format!("a text of at most {MAX_TEMPLATE_NAME_CHARS} characters"),
            ));
        }
        Some(_) => {
            return Err(FileError::field(
                TEMPLATE_NAME_KEY,
                &lines,
                "a text".to_owned(),
            ));
        }
    };
    schema::check_keys(&given, &lines)?;
    let mut room = schema::to_room(&mut given, &lines)?;
    schema::resolve_repo_path(&mut given, &mut room, folder, &lines)?;
    schema::check_room(&given, &room).map_err(|error| FileError::Check(error.to_string()))?;
    Ok(ReadFile {
        template_name,
        given,
        room,
    })
}

/// Writes a template as a file (sections 3.3, 4 and 7). `spec` is in the
/// form of M5 (`NewRoom::upgraded`). `folder` is the folder of the new
/// file: a repository path in it becomes relative.
///
/// # Errors
///
/// [`FileError::Io`] when the writer of the encoding fails.
pub fn write(
    template_name: &str,
    spec: &NewRoom,
    format: Format,
    folder: &Path,
) -> Result<String, FileError> {
    let fault = |error: String| {
        tracing::warn!(%error, "a template file could not be written");
        FileError::Io("the writer failed".to_owned())
    };
    // The JSON text of `NewRoom` keeps the order of its fields.
    let text = serde_json::to_string(spec).map_err(|error| fault(error.to_string()))?;
    let mut node: Node = serde_json::from_str(&text).map_err(|error| fault(error.to_string()))?;
    if let Some(Node::Array(agents)) = node.get_mut("agents") {
        for agent in agents {
            for refused in schema::REFUSED_FIELDS {
                if let Some(key) = refused.strip_prefix("agents[].") {
                    agent.remove(key);
                }
            }
        }
    }
    if let Some(Node::String(path)) = node.get_mut("repoPath") {
        *path = schema::exported_repo_path(path, folder);
    }
    let Node::Object(entries) = node else {
        return Err(fault("the room is not a table".to_owned()));
    };
    let mut root = vec![
        (VERSION_KEY.to_owned(), Node::Number(FILE_VERSION.into())),
        (
            TEMPLATE_NAME_KEY.to_owned(),
            Node::String(template_name.to_owned()),
        ),
    ];
    root.extend(entries);
    let node = Node::Object(root);
    match format {
        Format::Json => serde_json::to_string_pretty(&node)
            .map(|mut text| {
                text.push('\n');
                text
            })
            .map_err(|error| fault(error.to_string())),
        Format::Yaml => Ok(yaml::write(&node, COMMENT)),
        Format::Toml => {
            let spec_value =
                serde_json::to_value(spec).map_err(|error| fault(error.to_string()))?;
            let node = toml_nulls(&node, &spec_value, "");
            toml_format::write(&node, COMMENT).map_err(fault)
        }
    }
}

/// `node` with each `null` replaced for TOML (section 3.3): the text
/// `"none"` in a field that takes no text, and no entry in a field that
/// takes text.
fn toml_nulls(node: &Node, spec: &Value, path: &str) -> Node {
    match node {
        Node::Object(entries) => Node::Object(
            entries
                .iter()
                .filter_map(|(key, value)| {
                    let child = child_path(path, key);
                    match value {
                        Node::Null if schema::takes_text(spec, &child) => None,
                        Node::Null => Some((key.clone(), Node::String(schema::NONE_TEXT.into()))),
                        other => Some((key.clone(), toml_nulls(other, spec, &child))),
                    }
                })
                .collect(),
        ),
        Node::Array(items) => Node::Array(
            items
                .iter()
                .enumerate()
                .map(|(index, item)| toml_nulls(item, spec, &format!("{path}[{index}]")))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// The file name that the save panel suggests: `<template slug>.toml`.
pub fn suggested_file_name(template_name: &str) -> String {
    let slug = crate::export::slug(template_name);
    let slug = if slug == "room" { "template" } else { &slug };
    format!("{slug}.{}", Format::Toml.extension())
}

/// The open panel of the core. The app uses the Rust side of the dialog
/// plugin (`commands/templates.rs`). Tests use a stand-in.
#[async_trait]
pub trait OpenPanel: Send + Sync {
    /// Asks the user for a template file. `None`: the user cancelled.
    ///
    /// # Errors
    ///
    /// Returns [`FileError::Panel`] when the panel failed.
    async fn choose(&self) -> Result<Option<PathBuf>, FileError>;
}

/// The save panel of the core for a template file. Tests use a stand-in.
#[async_trait]
pub trait SavePanel: Send + Sync {
    /// Asks the user for the path of the new file, with `suggested` as the
    /// file name. `None`: the user cancelled.
    ///
    /// # Errors
    ///
    /// Returns [`FileError::Panel`] when the panel failed.
    async fn choose(&self, suggested: &str) -> Result<Option<PathBuf>, FileError>;
}

/// Reads the template file at `path` (at most [`MAX_FILE_BYTES`]; a
/// symbolic link, a FIFO and a device are refused), off the async runtime.
///
/// # Errors
///
/// Returns a [`FileError`].
pub async fn read_path(path: &Path) -> Result<ReadFile, FileError> {
    let format = Format::of_path(path)?;
    let folder = path.parent().map(Path::to_path_buf).unwrap_or_default();
    let owned = path.to_path_buf();
    let bytes =
        tokio::task::spawn_blocking(move || platform::read_regular_file(&owned, MAX_FILE_BYTES))
            .await
            .map_err(|error| FileError::Io(error.to_string()))?
            .map_err(|error| {
                tracing::debug!(%error, "a template file could not be read");
                // `read_regular_file` gives `InvalidData` only for a file over `max`.
                if error.kind() == std::io::ErrorKind::InvalidData {
                    FileError::TooLarge
                } else {
                    FileError::Io(io_kind(&error))
                }
            })?;
    read(&bytes, format, &folder)
}

/// The kind of an I/O error as text, with no path.
fn io_kind(error: &std::io::Error) -> String {
    match error.kind() {
        std::io::ErrorKind::NotFound => "the file does not exist".to_owned(),
        std::io::ErrorKind::PermissionDenied => "permission denied".to_owned(),
        std::io::ErrorKind::InvalidInput => "not a regular file".to_owned(),
        kind => kind.to_string(),
    }
}

/// Writes `text` to `path` (section 11): a new file with mode 0600 and a
/// short random name in the same folder, then a rename. A failed write
/// removes the temporary file, so no partial file stays. Returns the count
/// of bytes.
///
/// # Errors
///
/// [`FileError::Io`] with the kind of the error, and no path.
pub async fn write_path(path: &Path, text: &str) -> Result<u64, FileError> {
    let folder = match (path.parent(), path.file_name()) {
        (Some(folder), Some(_)) if !folder.as_os_str().is_empty() => folder,
        _ => {
            return Err(FileError::Io(
                "the path has no folder or no file name".to_owned(),
            ));
        }
    };
    let mut random = [0_u8; 8];
    getrandom::fill(&mut random).map_err(|error| FileError::Io(error.to_string()))?;
    let suffix: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
    let temp = folder.join(format!("{TEMP_PREFIX}{suffix}.part"));
    let io = |error: std::io::Error| {
        tracing::warn!(%error, "a template file could not be written");
        FileError::Io(io_kind(&error))
    };
    // One `open` with no wait, so that the guard exists before the next
    // `.await`: a drop of this future at any point removes the file.
    let file = platform::create_private_file(&temp).map_err(io)?;
    let mut partial = Partial(Some(temp.clone()));
    let mut file = tokio::fs::File::from_std(file);
    let written = async {
        file.write_all(text.as_bytes()).await?;
        file.flush().await?;
        file.sync_all().await
    }
    .await;
    drop(file);
    let result = match written {
        Ok(()) => tokio::fs::rename(&temp, path).await,
        Err(error) => Err(error),
    };
    match result {
        Ok(()) => {
            partial.0 = None;
            Ok(text.len() as u64)
        }
        Err(error) => {
            if let Err(remove) = tokio::fs::remove_file(&temp).await
                && remove.kind() != std::io::ErrorKind::NotFound
            {
                tracing::warn!(error = %remove, "the temporary file of a failed template export stays");
            }
            partial.0 = None;
            Err(io(error))
        }
    }
}

/// The temporary file of a write that is not done. A drop removes it.
struct Partial(Option<PathBuf>);

impl Drop for Partial {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests;
