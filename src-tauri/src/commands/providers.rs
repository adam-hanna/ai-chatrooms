//! Commands about the providers (`docs/design.md`, section 8.2).
//!
//! M4 (`docs/design-m4.md`, sections 6 and 14.1): `choose_cli_path`,
//! `clear_cli_path`, `get_provider_settings` and `set_provider_settings`.
//! `get_provider_settings` reads the store key of section 4.3. Issue 3.2
//! builds the other three, and the `release_key_route` call of
//! `list_providers { refresh: true }`; until then each of the three returns
//! `NotImplemented` (the error kind `internal`). No command takes a path:
//! the core opens the file panel itself (section 6.5).
//!
//! Each command waits for the core and calls a plain function `<name>_with`
//! that takes the [`Core`]. Tests with no Tauri runtime (issue #75) call that
//! function.

use tauri::State;

use super::support::{ready, store_error, supervisor_error};

use crate::error::CommandError;
use crate::model::{ModelOption, ModelOptions, ProviderId, ProviderSettings, ProviderStatus};
use crate::state::{Core, CoreState};
use crate::store::StoreError;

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

/// M4: the user chooses the CLI of a provider in a file panel that the core
/// opens (`docs/design-m4.md`, sections 6.2 and 6.5). Returns the path, or
/// `None` when the user cancelled.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn choose_cli_path(
    core: State<'_, CoreState>,
    provider: ProviderId,
) -> Result<Option<String>, CommandError> {
    choose_cli_path_with(&*ready(&core, "choose_cli_path").await?, provider).await
}

/// The body of [`choose_cli_path`].
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn choose_cli_path_with(
    core: &Core,
    provider: ProviderId,
) -> Result<Option<String>, CommandError> {
    const COMMAND: &str = "choose_cli_path";
    tracing::debug!(command = COMMAND, provider = %provider, "command");
    let _ = core;
    Err(store_error(COMMAND, StoreError::NotImplemented))
}

/// M4: removes the CLI path setting of a provider (section 6.2).
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn clear_cli_path(
    core: State<'_, CoreState>,
    provider: ProviderId,
) -> Result<(), CommandError> {
    clear_cli_path_with(&*ready(&core, "clear_cli_path").await?, provider).await
}

/// The body of [`clear_cli_path`].
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn clear_cli_path_with(core: &Core, provider: ProviderId) -> Result<(), CommandError> {
    const COMMAND: &str = "clear_cli_path";
    tracing::debug!(command = COMMAND, provider = %provider, "command");
    let _ = core;
    Err(store_error(COMMAND, StoreError::NotImplemented))
}

/// M4: the provider settings (decision 1, section 6.3).
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn get_provider_settings(
    core: State<'_, CoreState>,
) -> Result<ProviderSettings, CommandError> {
    get_provider_settings_with(&*ready(&core, "get_provider_settings").await?).await
}

/// The body of [`get_provider_settings`].
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn get_provider_settings_with(core: &Core) -> Result<ProviderSettings, CommandError> {
    const COMMAND: &str = "get_provider_settings";
    tracing::debug!(command = COMMAND, "command");
    core.store()
        .provider_settings()
        .await
        .map_err(|error| store_error(COMMAND, error))
}

/// M4: writes the provider settings. When an opt-in goes off, it calls
/// `SupervisorHandle::release_key_route` and returns after it (section
/// 6.3). Returns the statuses after a refresh.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn set_provider_settings(
    core: State<'_, CoreState>,
    settings: ProviderSettings,
) -> Result<Vec<ProviderStatus>, CommandError> {
    set_provider_settings_with(&*ready(&core, "set_provider_settings").await?, settings).await
}

/// The body of [`set_provider_settings`].
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn set_provider_settings_with(
    core: &Core,
    settings: ProviderSettings,
) -> Result<Vec<ProviderStatus>, CommandError> {
    const COMMAND: &str = "set_provider_settings";
    tracing::debug!(command = COMMAND, "command");
    let _ = (core, settings);
    Err(store_error(COMMAND, StoreError::NotImplemented))
}
