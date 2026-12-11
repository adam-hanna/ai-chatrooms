//! Commands about members (`docs/design.md`, section 8.2;
//! `docs/design-m3.md`, sections 9.4, 10 and 13.1).
//!
//! Each command waits for the core and calls a plain function `<name>_with`
//! that takes the [`Core`]. Tests with no Tauri runtime (issue #75) call that
//! function.

use tauri::State;

use super::support::{hub_error, ready, supervisor_error};
use crate::error::CommandError;
use crate::model::{AgentSettings, MemberId, MemberView};
use crate::state::{Core, CoreState};

/// Starts a member in the state `error` again.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn retry_member(
    core: State<'_, CoreState>,
    member_id: MemberId,
) -> Result<(), CommandError> {
    retry_member_with(&*ready(&core, "retry_member").await?, member_id).await
}

/// The body of [`retry_member`]. The supervisor decides if the member can
/// start again.
///
/// # Errors
///
/// Returns a [`CommandError`]. The kind is `not_found` when no agent runs for
/// the member, and `unavailable` when the supervisor stopped.
pub async fn retry_member_with(core: &Core, member_id: MemberId) -> Result<(), CommandError> {
    const COMMAND: &str = "retry_member";
    tracing::debug!(command = COMMAND, member = %member_id, "command");
    core.supervisors()
        .retry(member_id)
        .await
        .map_err(|error| supervisor_error(COMMAND, error))
}

/// Stop the running turn of an agent (`docs/design-m3.md`, section 10.2).
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn stop_turn(
    core: State<'_, CoreState>,
    member_id: MemberId,
) -> Result<(), CommandError> {
    stop_turn_with(&*ready(&core, "stop_turn").await?, member_id).await
}

/// The body of [`stop_turn`]. A member with no turn gives `invalid`.
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn stop_turn_with(core: &Core, member_id: MemberId) -> Result<(), CommandError> {
    const COMMAND: &str = "stop_turn";
    tracing::debug!(command = COMMAND, member = %member_id, "command");
    core.supervisors()
        .stop_turn(member_id)
        .await
        .map_err(|error| supervisor_error(COMMAND, error))
}

/// Start a new session for an agent in `error` (section 9.4).
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn start_fresh(
    core: State<'_, CoreState>,
    member_id: MemberId,
) -> Result<(), CommandError> {
    start_fresh_with(&*ready(&core, "start_fresh").await?, member_id).await
}

/// The body of [`start_fresh`].
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn start_fresh_with(core: &Core, member_id: MemberId) -> Result<(), CommandError> {
    const COMMAND: &str = "start_fresh";
    tracing::debug!(command = COMMAND, member = %member_id, "command");
    core.supervisors()
        .start_fresh(member_id)
        .await
        .map_err(|error| supervisor_error(COMMAND, error))
}

/// Replaces the settings of an agent (section 10.1).
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn edit_member(
    core: State<'_, CoreState>,
    member_id: MemberId,
    settings: AgentSettings,
) -> Result<MemberView, CommandError> {
    edit_member_with(&*ready(&core, "edit_member").await?, member_id, settings).await
}

/// The body of [`edit_member`]. The hub checks the settings.
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn edit_member_with(
    core: &Core,
    member_id: MemberId,
    settings: AgentSettings,
) -> Result<MemberView, CommandError> {
    const COMMAND: &str = "edit_member";
    tracing::debug!(command = COMMAND, member = %member_id, "command");
    core.hub()
        .edit_member(member_id, settings)
        .await
        .map_err(|error| hub_error(COMMAND, error))
}
