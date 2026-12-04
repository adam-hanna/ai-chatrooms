//! Commands about members (`docs/design.md`, section 8.2).
//!
//! Stub of wave 0 (#56): the signature is final, and the body returns a
//! `CommandError` of the kind `unavailable`. Issue #69 writes the body.

use tauri::State;

use crate::error::CommandError;
use crate::model::MemberId;
use crate::state::CoreState;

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
    let _ = (core, member_id);
    Err(CommandError::unavailable(
        "retry_member is not implemented (issue #69)",
    ))
}
