//! Commands about members (`docs/design.md`, section 8.2).
//!
//! Each command waits for the core and calls a plain function `<name>_with`
//! that takes the [`Core`]. Tests with no Tauri runtime (issue #75) call that
//! function.

use tauri::State;

use super::support::{ready, supervisor_error};
use crate::error::CommandError;
use crate::model::MemberId;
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
