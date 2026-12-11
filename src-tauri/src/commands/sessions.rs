//! Commands about the sessions of a CLI, for an adopted session
//! (`docs/design-m3.md`, sections 9.1 and 13.1; PRD F3).

use std::path::PathBuf;

use tauri::State;

use super::support::{ready, room_not_found, store_error, supervisor_error};
use crate::error::{CommandError, ErrorKind};
use crate::model::{ProviderId, RoomId, SessionId, SessionOption};
use crate::state::{Core, CoreState};

/// The sessions of a provider in the repository folder of a room.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn list_sessions(
    core: State<'_, CoreState>,
    room_id: RoomId,
    provider: ProviderId,
) -> Result<Vec<SessionOption>, CommandError> {
    list_sessions_with(&*ready(&core, "list_sessions").await?, room_id, provider).await
}

/// The body of [`list_sessions`]. A room with no repository path, and a
/// provider that cannot list its sessions, give `invalid`.
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn list_sessions_with(
    core: &Core,
    room_id: RoomId,
    provider: ProviderId,
) -> Result<Vec<SessionOption>, CommandError> {
    const COMMAND: &str = "list_sessions";
    tracing::debug!(command = COMMAND, room = %room_id, provider = %provider, "command");
    let Some(room) = core
        .store()
        .room(&room_id)
        .await
        .map_err(|error| store_error(COMMAND, error))?
    else {
        return Err(room_not_found(COMMAND, room_id));
    };
    let Some(repo_path) = room.repo_path else {
        return Err(CommandError::new(
            ErrorKind::Invalid,
            "the room has no repository folder",
        ));
    };
    let can_list = core
        .providers()
        .capabilities(&provider)
        .is_some_and(|capabilities| capabilities.list_sessions);
    if !can_list {
        return Err(CommandError::new(
            ErrorKind::Invalid,
            "this provider cannot list its sessions",
        ));
    }
    core.supervisors()
        .list_sessions(provider, PathBuf::from(repo_path))
        .await
        .map_err(|error| supervisor_error(COMMAND, error))
}

/// One session by its vendor ID, for a pasted ID.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn describe_session(
    core: State<'_, CoreState>,
    provider: ProviderId,
    session_id: SessionId,
) -> Result<SessionOption, CommandError> {
    describe_session_with(
        &*ready(&core, "describe_session").await?,
        provider,
        session_id,
    )
    .await
}

/// The body of [`describe_session`].
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn describe_session_with(
    core: &Core,
    provider: ProviderId,
    session_id: SessionId,
) -> Result<SessionOption, CommandError> {
    const COMMAND: &str = "describe_session";
    tracing::debug!(command = COMMAND, provider = %provider, "command");
    core.supervisors()
        .describe_session(provider, session_id)
        .await
        .map_err(|error| supervisor_error(COMMAND, error))
}
