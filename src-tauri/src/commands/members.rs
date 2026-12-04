//! Commands about members (`docs/design.md`, section 8.2).
//!
//! Each command waits for the core and calls a plain function `<name>_with`
//! that takes the [`Core`]. Tests with no Tauri runtime (issue #75) call that
//! function.
//!
//! Stub of wave 0 (#56): the signatures are final, and the body returns a
//! `CommandError` of the kind `unavailable`. Issue #69 writes the body.

use tauri::State;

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
    retry_member_with(&*core.ready().await?, member_id).await
}

/// The body of [`retry_member`].
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn retry_member_with(core: &Core, member_id: MemberId) -> Result<(), CommandError> {
    let _ = (core, member_id);
    Err(CommandError::unavailable(
        "retry_member is not implemented (issue #69)",
    ))
}
