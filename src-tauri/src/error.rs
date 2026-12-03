//! The error type of the core, and the error that Tauri commands send to the UI.

use serde::Serialize;

/// An error in the core.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// A database operation failed.
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),

    /// A database migration failed.
    #[error("database migration failed: {0}")]
    Migration(#[from] sqlx::migrate::MigrateError),

    /// A file system operation failed.
    #[error("file system error: {0}")]
    Io(#[from] std::io::Error),

    /// Tauri failed, for example to find a path or to send an event.
    #[error("tauri error: {0}")]
    Tauri(#[from] tauri::Error),

    /// The data directory setting is not valid.
    #[error("data directory: {0}")]
    DataDir(String),

    /// The core did not start. The text tells why.
    #[error("the core did not start: {0}")]
    Startup(String),
}

/// The result type of the core.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// The kind of a [`CommandError`]. The UI can make decisions on the kind. It must
/// not make decisions on the message text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    /// The core did not start.
    Startup,
    /// The database failed.
    Database,
    /// The file system failed.
    Io,
    /// An error that the UI cannot correct.
    Internal,
}

/// The error that a Tauri command returns. Tauri serializes it, and the `invoke`
/// promise in the UI rejects with it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct CommandError {
    /// The kind of the error.
    pub kind: ErrorKind,
    /// A message for the user. It is not a stable value.
    pub message: String,
}

impl From<Error> for CommandError {
    fn from(error: Error) -> Self {
        let kind = match &error {
            Error::Startup(_) | Error::DataDir(_) => ErrorKind::Startup,
            Error::Database(_) | Error::Migration(_) => ErrorKind::Database,
            Error::Io(_) => ErrorKind::Io,
            Error::Tauri(_) => ErrorKind::Internal,
        };
        Self {
            kind,
            message: error.to_string(),
        }
    }
}
