//! The JSON encoding of a template file. `serde_json` reads the text into a
//! [`Node`], which refuses a key that occurs two times. The depth limit of
//! `serde_json` (128) applies.

use super::node::Node;
use super::{FileError, Format, Position};

/// Reads a JSON template file.
///
/// # Errors
///
/// [`FileError::Syntax`] with the line and the column of the error, or
/// [`FileError::Form`] for a key that occurs two times.
pub fn read(text: &str) -> Result<Node, FileError> {
    serde_json::from_str::<Node>(text).map_err(|error| {
        let position = (error.line() > 0).then(|| Position {
            line: error.line(),
            column: error.column(),
        });
        if error.to_string().starts_with(super::node::DUPLICATE_KEY) {
            return FileError::Form {
                position,
                reason: super::node::DUPLICATE_KEY.to_owned(),
            };
        }
        tracing::debug!(%error, "a JSON template file does not parse");
        FileError::Syntax {
            format: Format::Json,
            position,
        }
    })
}
