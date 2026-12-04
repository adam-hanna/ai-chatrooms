//! Commands about the providers (`docs/design.md`, section 8.2).
//!
//! Each command waits for the core and calls a plain function `<name>_with`
//! that takes the [`Core`]. Tests with no Tauri runtime (issue #75) call that
//! function.

use tauri::State;

use super::support::ready;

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
    list_providers_with(&*ready(&core, "list_providers").await?, refresh).await
}

/// The body of [`list_providers`]. `refresh: false` returns the statuses of
/// the last refresh and runs nothing. `refresh: true` runs
/// `ProviderService::refresh`, which has its own time limits and sends
/// `providers://changed` (`docs/design.md`, section 6).
///
/// # Errors
///
/// Returns a [`CommandError`]. The provider service gives no error: a provider
/// that fails a check has a status that says why.
pub async fn list_providers_with(
    core: &Core,
    refresh: bool,
) -> Result<Vec<ProviderStatus>, CommandError> {
    tracing::debug!(command = "list_providers", refresh, "command");
    let providers = core.providers();
    Ok(if refresh {
        providers.refresh().await
    } else {
        providers.statuses()
    })
}
