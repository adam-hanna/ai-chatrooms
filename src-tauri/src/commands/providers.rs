//! Commands about the providers (`docs/design.md`, section 8.2).
//!
//! Each command waits for the core and calls a plain function `<name>_with`
//! that takes the [`Core`]. Tests with no Tauri runtime (issue #75) call that
//! function.

use tauri::State;

use super::support::{ready, supervisor_error};

use crate::error::CommandError;
use crate::model::{ModelOption, ModelOptions, ProviderId, ProviderStatus};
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

/// Returns the models of a provider for the agent form (PRD 6.3, 11.6). With
/// `refresh: true` the supervisor reads them again.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn list_models(
    core: State<'_, CoreState>,
    provider: ProviderId,
    refresh: bool,
) -> Result<ModelOptions, CommandError> {
    list_models_with(&*ready(&core, "list_models").await?, provider, refresh).await
}

/// The body of [`list_models`]. Only the supervisor calls a driver
/// (`docs/design-m2.md`, section 6.6). M4: the answer has the mark
/// `from_fallback` (`docs/design-m4.md`, section 5.4).
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn list_models_with(
    core: &Core,
    provider: ProviderId,
    refresh: bool,
) -> Result<ModelOptions, CommandError> {
    const COMMAND: &str = "list_models";
    tracing::debug!(command = COMMAND, provider = %provider, refresh, "command");
    let list = core
        .supervisors()
        .list_models(provider, refresh)
        .await
        .map_err(|error| supervisor_error(COMMAND, error))?;
    Ok(ModelOptions {
        models: list
            .models
            .into_iter()
            .map(|model| ModelOption {
                id: model.id,
                display_name: model.display_name,
                is_default: model.is_default,
                effort_levels: model.effort_levels,
            })
            .collect(),
        from_fallback: list.from_fallback,
    })
}
