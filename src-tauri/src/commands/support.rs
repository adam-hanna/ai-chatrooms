//! Helpers of the command bodies: the map from an error of the core to a
//! [`CommandError`] that is safe to show, and the log of a failed command.
//!
//! The UI shows `CommandError.message` to the user. Thus the message never
//! holds the text of a database error, which can name a file, a table or a
//! column. The log gets that text. No log line holds a message body.

use std::fmt::Display;

use crate::error::{CommandError, ErrorKind};
use crate::hub::HubError;
use crate::store::StoreError;
use crate::supervisor::SupervisorError;

/// The message of a database error.
pub(super) const DATABASE_FAILED: &str = "the database failed; the log has the details";

/// The message when the store is closed because the core stops.
pub(super) const CORE_STOPPING: &str = "the core is stopping";

/// Logs a failed command. An error that the user can correct is normal, so it
/// goes to the debug level. Each other error is a warning.
fn log_failure(command: &'static str, error: &CommandError, detail: &dyn Display) {
    match error.kind {
        ErrorKind::Invalid | ErrorKind::NotFound => {
            tracing::debug!(command, kind = ?error.kind, %detail, "the command failed");
        }
        ErrorKind::Startup
        | ErrorKind::Database
        | ErrorKind::Io
        | ErrorKind::Internal
        | ErrorKind::Unavailable => {
            tracing::warn!(command, kind = ?error.kind, %detail, "the command failed");
        }
    }
}

/// Maps an error of a store read.
pub(super) fn store_error(command: &'static str, error: StoreError) -> CommandError {
    let detail = error.to_string();
    let mapped = match error {
        // `Store::close` at the exit of the app closes the pools. A command
        // that arrives after it gets a defined error.
        StoreError::Database(sqlx::Error::PoolClosed) => {
            CommandError::new(ErrorKind::Unavailable, CORE_STOPPING)
        }
        StoreError::Database(_) | StoreError::Corrupt(_) => {
            CommandError::new(ErrorKind::Database, DATABASE_FAILED)
        }
        // The other texts hold only IDs and names that the user gave.
        other @ (StoreError::NotFound(_)
        | StoreError::Conflict(_)
        | StoreError::HubWriterTaken
        | StoreError::NotImplemented) => CommandError::from(other),
    };
    log_failure(command, &mapped, &detail);
    mapped
}

/// Maps an error of the hub. The text of a `HubError` is written for the
/// sender (`docs/design.md`, section 5.3), so the UI shows it as it is. The
/// text of `HubError::Store` is general, and the log gets the store error.
pub(super) fn hub_error(command: &'static str, error: HubError) -> CommandError {
    let detail = match &error {
        HubError::Store(store) => store.to_string(),
        other => other.to_string(),
    };
    let mapped = CommandError::from(error);
    log_failure(command, &mapped, &detail);
    mapped
}

/// Maps an error of the supervisor.
pub(super) fn supervisor_error(command: &'static str, error: SupervisorError) -> CommandError {
    let detail = error.to_string();
    let mapped = CommandError::from(error);
    log_failure(command, &mapped, &detail);
    mapped
}

/// The error of a request for a room that does not exist. The text is the
/// text of [`HubError::RoomNotFound`], so that a read and a hub command give
/// the same text.
pub(super) fn room_not_found(command: &'static str, room: crate::model::RoomId) -> CommandError {
    hub_error(command, HubError::RoomNotFound(room))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{MemberId, RoomId};

    #[test]
    fn a_database_error_shows_a_fixed_text() {
        let error = store_error(
            "test",
            StoreError::Database(sqlx::Error::Protocol(
                "no such table: rooms at /private/data/ai-chatrooms.db".into(),
            )),
        );
        assert_eq!(
            error,
            CommandError::new(ErrorKind::Database, DATABASE_FAILED)
        );
        let error = store_error("test", StoreError::Corrupt("members.kind: x".into()));
        assert_eq!(
            error,
            CommandError::new(ErrorKind::Database, DATABASE_FAILED)
        );
    }

    #[test]
    fn a_closed_store_is_unavailable() {
        let error = store_error("test", StoreError::Database(sqlx::Error::PoolClosed));
        assert_eq!(
            error,
            CommandError::new(ErrorKind::Unavailable, CORE_STOPPING)
        );
    }

    #[test]
    fn the_other_store_errors_keep_the_map_of_error_rs() {
        assert_eq!(
            store_error("test", StoreError::NotFound("room r".into())).kind,
            ErrorKind::NotFound
        );
        assert_eq!(
            store_error("test", StoreError::Conflict("name".into())).kind,
            ErrorKind::Invalid
        );
        assert_eq!(
            store_error("test", StoreError::NotImplemented).kind,
            ErrorKind::Unavailable
        );
    }

    #[test]
    fn hub_and_supervisor_errors_keep_their_text() {
        let error = hub_error(
            "test",
            HubError::UnknownMember {
                name: "x".into(),
                members: vec!["impl".into()],
            },
        );
        assert_eq!(error.kind, ErrorKind::Invalid);
        assert_eq!(error.message, "unknown member \"x\"; members are: impl");
        let error = hub_error(
            "test",
            HubError::Store(StoreError::Database(sqlx::Error::Protocol(
                "/private/path".into(),
            ))),
        );
        assert_eq!(error.kind, ErrorKind::Database);
        assert!(!error.message.contains("/private"), "{}", error.message);
        let error = supervisor_error("test", SupervisorError::UnknownMember(MemberId::from("m")));
        assert_eq!(error.kind, ErrorKind::NotFound);
        let error = room_not_found("test", RoomId::from("r9"));
        assert_eq!(
            error,
            CommandError::new(ErrorKind::NotFound, "unknown room r9")
        );
    }
}
