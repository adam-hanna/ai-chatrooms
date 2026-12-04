//! Commands about the providers (`docs/design.md`, section 8.2).
//!
//! Each command waits for the core and calls a plain function `<name>_with`
//! that takes the [`Core`]. Tests with no Tauri runtime (issue #75) call that
//! function.
//!
//! Stub of wave 0 (#56): the signatures are final, and the body returns a
//! `CommandError` of the kind `unavailable`. Issue #69 writes the body.

use tauri::State;

use crate::error::CommandError;
use crate::model::ProviderStatus;
use crate::state::{Core, CoreState};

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
    list_providers_with(&*core.ready().await?, refresh).await
}

/// The body of [`list_providers`].
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn list_providers_with(
    core: &Core,
    refresh: bool,
) -> Result<Vec<ProviderStatus>, CommandError> {
    let _ = (core, refresh);
    Err(CommandError::unavailable(
        "list_providers is not implemented (issue #69)",
    ))
}
