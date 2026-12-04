//! Commands about the providers (`docs/design.md`, section 8.2).
//!
//! Stub of wave 0 (#56): the signature is final, and the body returns a
//! `CommandError` of the kind `unavailable`. Issue #69 writes the body.

use tauri::State;

use crate::error::CommandError;
use crate::model::ProviderStatus;
use crate::state::CoreState;

/// Returns the status of each provider. With `refresh: true` it finds and
/// checks each CLI again first.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn list_providers(
    core: State<'_, CoreState>,
    refresh: bool,
) -> Result<Vec<ProviderStatus>, CommandError> {
    let _ = (core, refresh);
    Err(CommandError::unavailable(
        "list_providers is not implemented (issue #69)",
    ))
}
