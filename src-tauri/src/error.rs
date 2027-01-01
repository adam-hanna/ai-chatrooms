//! The error type of the core, and the error that Tauri commands send to the UI.

use serde::Serialize;

use crate::bus_mcp::BusError;
use crate::catalog::CatalogError;
use crate::hub::HubError;
use crate::process::ProcessError;
use crate::store::StoreError;
use crate::store::copy::CopyError;
use crate::supervisor::SupervisorError;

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

    /// A store method failed.
    #[error("store error: {0}")]
    Store(#[from] StoreError),

    /// The process module failed, for example the process manager did not
    /// start.
    #[error("process error: {0}")]
    Process(#[from] ProcessError),

    /// The bus MCP server failed.
    #[error("bus error: {0}")]
    Bus(#[from] BusError),

    /// M4: the provider catalog is not valid (`docs/design-m4.md`, section
    /// 5.2). The core does not start.
    #[error("provider catalog: {0}")]
    Catalog(#[from] CatalogError),
}

impl From<CopyError> for Error {
    /// The updater: the database copy before an update failed
    /// (`docs/design-updater.md`, section 8.3). The core does not start, no
    /// migration ran, and the database did not change. The UI shows the text
    /// of [`CopyError`] as the reason of [`Error::Startup`].
    fn from(error: CopyError) -> Self {
        Self::Startup(error.to_string())
    }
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
    /// The request is not valid, and the user can correct it, for example a
    /// member name that is not known (a `HubError`).
    Invalid,
    /// The room or the member does not exist.
    NotFound,
    /// An actor of the core stopped or is not available.
    Unavailable,
    /// The stored value differs from the value that the form loaded, for
    /// example because another screen changed it. The core wrote nothing.
    /// The UI reads the new values and the user saves again (issue #500;
    /// `docs/design-phone.md`, section 11.2).
    Conflict,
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

impl CommandError {
    /// An error with this kind and message.
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    /// An error of the kind [`ErrorKind::Unavailable`].
    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Unavailable, message)
    }
}

impl From<Error> for CommandError {
    fn from(error: Error) -> Self {
        let kind = match &error {
            Error::Startup(_) | Error::DataDir(_) | Error::Catalog(_) => ErrorKind::Startup,
            Error::Database(_) | Error::Migration(_) => ErrorKind::Database,
            Error::Io(_) => ErrorKind::Io,
            Error::Tauri(_) | Error::Process(_) | Error::Bus(_) => ErrorKind::Internal,
            Error::Store(store) => return Self::from_store(store, error.to_string()),
        };
        Self::new(kind, error.to_string())
    }
}

impl CommandError {
    fn from_store(error: &StoreError, message: String) -> Self {
        let kind = match error {
            StoreError::Database(_) | StoreError::Corrupt(_) => ErrorKind::Database,
            StoreError::NotFound(_) => ErrorKind::NotFound,
            StoreError::Conflict(_) => ErrorKind::Invalid,
            StoreError::HubWriterTaken => ErrorKind::Internal,
            StoreError::NotImplemented => ErrorKind::Internal,
        };
        Self::new(kind, message)
    }
}

impl From<StoreError> for CommandError {
    fn from(error: StoreError) -> Self {
        let message = error.to_string();
        Self::from_store(&error, message)
    }
}

impl From<HubError> for CommandError {
    /// A `HubError` that the user can correct is `invalid`. The UI shows its
    /// text near the control that sent the request.
    fn from(error: HubError) -> Self {
        let message = error.to_string();
        match error {
            HubError::Stopped => Self::new(ErrorKind::Unavailable, message),
            HubError::Store(store) => Self::from_store(&store, message),
            HubError::RoomNotFound(_) | HubError::MemberNotFound(_) => {
                Self::new(ErrorKind::NotFound, message)
            }
            HubError::RoomClosed
            | HubError::UnknownMember { .. }
            | HubError::EmptyBody
            | HubError::BodyTooLarge { .. }
            | HubError::AllNotAllowed
            | HubError::UnknownReplyTo(_)
            | HubError::InvalidArguments(_)
            | HubError::NoRecipient
            | HubError::KindNotAllowed(_)
            | HubError::InvalidRoom(_)
            | HubError::DuplicateSend { .. }
            | HubError::NotModerator
            | HubError::NotUndecided { .. }
            | HubError::AlreadyDecided { .. }
            | HubError::NoRouteTarget
            | HubError::UnknownSeq(_)
            | HubError::NoteTooLong { .. }
            | HubError::CloseProposalOpen(_)
            | HubError::InvalidRoomState { .. }
            | HubError::TurnBudgetReached { .. }
            | HubError::InvalidSettings(_)
            | HubError::SessionInUse
            // M5 (`docs/design-m5.md`, section 9.4).
            | HubError::ModeratorRequired
            | HubError::NothingToAllow { .. }
            | HubError::DecideEarlierFirst { .. }
            | HubError::ReasonRequired
            | HubError::WaitingLimit { .. }
            | HubError::RefusedBefore { .. }
            | HubError::RosterTooLarge { .. }
            | HubError::SessionReplaced
            // #459 (`docs/design-agent-view.md`, section 7).
            | HubError::ControlSelf
            | HubError::ControlUnavailable { .. }
            | HubError::ControlLimit { .. }
            | HubError::RoomControlLimit
            // The updater (`docs/design-updater.md`, section 7.1).
            | HubError::AppUpdating => Self::new(ErrorKind::Invalid, message),
            HubError::NotImplemented(_) => Self::new(ErrorKind::Internal, message),
            HubError::Changed => Self::new(ErrorKind::Conflict, message),
        }
    }
}

impl From<SupervisorError> for CommandError {
    fn from(error: SupervisorError) -> Self {
        let kind = match error {
            SupervisorError::Stopped | SupervisorError::Provider(_) => ErrorKind::Unavailable,
            // M4 (`docs/design-m4.md`, section 6.3): `release_key_route`.
            SupervisorError::Timeout(_) => ErrorKind::Unavailable,
            SupervisorError::UnknownMember(_) => ErrorKind::NotFound,
            SupervisorError::NotImplemented => ErrorKind::Internal,
            // #577: the store did not write the answer of the human.
            SupervisorError::NotRecorded { .. } => ErrorKind::Database,
            // `docs/design-m3.md`, section 6.1.
            SupervisorError::NotRunning
            | SupervisorError::NotAnswerable
            | SupervisorError::NotOffered
            | SupervisorError::Unsupported(_) => ErrorKind::Invalid,
        };
        Self::new(kind, error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{MemberId, RoomId};

    #[test]
    fn hub_errors_map_to_the_kinds_of_design_7() {
        let cases = [
            (HubError::Stopped, ErrorKind::Unavailable),
            (
                HubError::Store(StoreError::NotFound("x".into())),
                ErrorKind::NotFound,
            ),
            (
                HubError::Store(StoreError::Database(sqlx::Error::RowNotFound)),
                ErrorKind::Database,
            ),
            (
                HubError::RoomNotFound(RoomId::from("r")),
                ErrorKind::NotFound,
            ),
            (
                HubError::MemberNotFound(MemberId::from("m")),
                ErrorKind::NotFound,
            ),
            (HubError::EmptyBody, ErrorKind::Invalid),
            (HubError::NoRecipient, ErrorKind::Invalid),
            (HubError::RoomClosed, ErrorKind::Invalid),
            // #459 (`docs/design-agent-view.md`, section 7).
            (HubError::ControlSelf, ErrorKind::Invalid),
            (
                HubError::ControlUnavailable {
                    name: "impl".into(),
                    state: crate::model::MemberState::Error,
                },
                ErrorKind::Invalid,
            ),
            (
                HubError::ControlLimit {
                    name: "impl".into(),
                },
                ErrorKind::Invalid,
            ),
            (HubError::RoomControlLimit, ErrorKind::Invalid),
            // Issue #500 (`docs/design-phone.md`, section 11.2).
            (HubError::Changed, ErrorKind::Conflict),
            (HubError::AppUpdating, ErrorKind::Invalid),
            (
                HubError::NotImplemented("moderator_control"),
                ErrorKind::Internal,
            ),
        ];
        for (error, kind) in cases {
            let text = error.to_string();
            let command = CommandError::from(error);
            assert_eq!(command.kind, kind, "{text}");
            assert_eq!(command.message, text);
        }
    }

    /// #459 (`docs/design-agent-view.md`, section 7): the texts of the
    /// control errors.
    #[test]
    fn the_control_errors_have_the_texts_of_the_design() {
        assert_eq!(
            HubError::ControlSelf.to_string(),
            "you cannot stop your own turn; end your turn instead"
        );
        assert_eq!(
            HubError::ControlUnavailable {
                name: "impl".into(),
                state: crate::model::MemberState::Stopped,
            }
            .to_string(),
            "\"impl\" is stopped now; ask the human to retry it"
        );
        assert_eq!(
            HubError::ControlLimit {
                name: "impl".into()
            }
            .to_string(),
            format!(
                "you used {} control actions on \"impl\" in the last hour; ask the human",
                crate::model::MAX_CONTROLS_PER_AGENT_HOUR
            )
        );
        assert_eq!(
            HubError::RoomControlLimit.to_string(),
            format!(
                "you used {} control actions in this room in the last hour; ask the human",
                crate::model::MAX_CONTROLS_PER_ROOM_HOUR
            )
        );
    }

    #[test]
    fn supervisor_and_store_errors_map_to_their_kinds() {
        assert_eq!(
            CommandError::from(SupervisorError::Stopped).kind,
            ErrorKind::Unavailable
        );
        assert_eq!(
            CommandError::from(SupervisorError::UnknownMember(MemberId::from("m"))).kind,
            ErrorKind::NotFound
        );
        // #577: each text says that the agent got no answer; only the text
        // of "Always allow" names the rule.
        for rule in [true, false] {
            let error = CommandError::from(SupervisorError::NotRecorded { rule });
            assert_eq!(error.kind, ErrorKind::Database);
            assert!(error.message.contains("The agent did not get it"));
            assert_eq!(error.message.contains("no rule"), rule, "{}", error.message);
        }
        assert_eq!(
            CommandError::from(StoreError::Conflict("name".into())).kind,
            ErrorKind::Invalid
        );
        assert_eq!(
            CommandError::from(Error::Store(StoreError::NotFound("r".into()))).kind,
            ErrorKind::NotFound
        );
    }

    #[test]
    fn the_new_kinds_are_snake_case_text() {
        assert_eq!(
            serde_json::to_value(ErrorKind::NotFound).unwrap(),
            "not_found"
        );
        assert_eq!(
            serde_json::to_value(ErrorKind::Unavailable).unwrap(),
            "unavailable"
        );
        assert_eq!(serde_json::to_value(ErrorKind::Invalid).unwrap(), "invalid");
        assert_eq!(
            serde_json::to_value(ErrorKind::Conflict).unwrap(),
            "conflict"
        );
    }
}
