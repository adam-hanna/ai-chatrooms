//! Commands of the in-app updater (`docs/design-updater.md`, section 4.2).
//!
//! Each command calls the update service (`update::UpdateService`, issue
//! U5), which is Tauri state of its own next to `CoreState`. Only
//! `set_update_settings` waits for the core. `skip_update` also writes the
//! key `settings.updates`, but only to a core that runs now. The others read
//! or change the memory of the service. `delete_database_copies` is in `data.rs` (issue U2).
//!
//! No command sends a request itself, and no command takes a URL, a path or
//! a version to install from the UI. No bus tool reaches these commands.
//! Each command is desktop only (`docs/design-phone.md`, sections 5.1 to
//! 5.3).

use std::sync::Arc;

use tauri::State;

use super::support::ready;
use crate::error::{CommandError, ErrorKind};
use crate::model::{ConfirmWhen, UpdateStatus};
use crate::state::CoreState;
use crate::update::{OpenUrl, ServiceError, UpdateCore, UpdateService};

/// [`OpenUrl`] with the Rust side of the opener plugin. The webview gets no
/// opener permission. Tests use a stand-in that opens nothing.
#[derive(Debug, Clone, Copy, Default)]
pub struct OpenerUrl;

impl OpenUrl for OpenerUrl {
    fn open(&self, url: &str) -> Result<(), String> {
        tauri_plugin_opener::open_url(url, None::<&str>).map_err(|error| error.to_string())
    }
}

/// The error of a refusal of the service.
fn service_error(command: &'static str, error: ServiceError) -> CommandError {
    match error {
        ServiceError::Unavailable(text) => {
            tracing::debug!(command, %text, "refused");
            CommandError::new(ErrorKind::Unavailable, text)
        }
        ServiceError::Invalid(text) => {
            tracing::debug!(command, %text, "refused");
            CommandError::new(ErrorKind::Invalid, text)
        }
        ServiceError::Internal(text) => {
            tracing::warn!(command, %text, "failed");
            CommandError::new(ErrorKind::Internal, text)
        }
    }
}

/// The state of the updater, from the memory of the service. It does not
/// wait for the core, and it never fails.
///
/// # Errors
///
/// Returns no error. The result type keeps the form of the other commands.
#[tauri::command]
pub async fn get_update_status(
    service: State<'_, UpdateService>,
) -> Result<UpdateStatus, CommandError> {
    tracing::debug!(command = "get_update_status", "command");
    Ok(service.status())
}

/// The switch "Check for updates" (section 5.2). It keeps the skipped
/// version. The service sends `update://changed` with its state.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn set_update_settings(
    core: State<'_, CoreState>,
    service: State<'_, UpdateService>,
    auto_check: bool,
) -> Result<(), CommandError> {
    const COMMAND: &str = "set_update_settings";
    tracing::debug!(command = COMMAND, auto_check, "command");
    let core = ready(&core, COMMAND).await?;
    service
        .set_auto_check(core as Arc<dyn UpdateCore>, auto_check)
        .await
        .map_err(|error| service_error(COMMAND, error))
}

/// A check now. Refused with `unavailable` when the switch is off, the
/// build is not configured or the core has not started.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn check_for_update(service: State<'_, UpdateService>) -> Result<(), CommandError> {
    const COMMAND: &str = "check_for_update";
    tracing::debug!(command = COMMAND, "command");
    service
        .check_now()
        .await
        .map_err(|error| service_error(COMMAND, error))
}

/// Starts the download of the offer. Refused when the action is `OpenPage`
/// or another step runs.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn start_update(service: State<'_, UpdateService>) -> Result<(), CommandError> {
    const COMMAND: &str = "start_update";
    tracing::debug!(command = COMMAND, "command");
    service
        .start_update()
        .await
        .map_err(|error| service_error(COMMAND, error))
}

/// The answer to the question after the download: restart now, or when no
/// agent works. Only in `Confirm` or `Waiting`.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn confirm_update(
    service: State<'_, UpdateService>,
    when: ConfirmWhen,
) -> Result<(), CommandError> {
    const COMMAND: &str = "confirm_update";
    tracing::debug!(command = COMMAND, ?when, "command");
    service
        .confirm(when)
        .await
        .map_err(|error| service_error(COMMAND, error))
}

/// Back to `Idle` from `Downloading`, `Confirm` or `Waiting`. The offer
/// stays.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn cancel_update(service: State<'_, UpdateService>) -> Result<(), CommandError> {
    const COMMAND: &str = "cancel_update";
    tracing::debug!(command = COMMAND, "command");
    service
        .cancel()
        .await
        .map_err(|error| service_error(COMMAND, error))
}

/// Hides the notice of the version of the offer. Each other version is
/// refused. It does not wait for the core (section 4.2): an offer exists
/// only after the start of the core.
///
/// # Errors
///
/// Returns a [`CommandError`]: `unavailable` while no core runs.
#[tauri::command]
pub async fn skip_update(
    core: State<'_, CoreState>,
    service: State<'_, UpdateService>,
    version: String,
) -> Result<(), CommandError> {
    const COMMAND: &str = "skip_update";
    tracing::debug!(command = COMMAND, %version, "command");
    let core = core.current().ok_or_else(|| {
        service_error(
            COMMAND,
            ServiceError::Unavailable(crate::update::STARTING_TEXT.to_owned()),
        )
    })?;
    service
        .skip(core as Arc<dyn UpdateCore>, version)
        .await
        .map_err(|error| service_error(COMMAND, error))
}

/// Removes `last_install` and `error`.
///
/// # Errors
///
/// Returns no error.
#[tauri::command]
pub async fn dismiss_update_result(service: State<'_, UpdateService>) -> Result<(), CommandError> {
    tracing::debug!(command = "dismiss_update_result", "command");
    service.dismiss();
    Ok(())
}

/// Opens the constant release page with the opener plugin.
///
/// # Errors
///
/// Returns a [`CommandError`] when the opener fails.
#[tauri::command]
pub async fn open_release_page(service: State<'_, UpdateService>) -> Result<(), CommandError> {
    const COMMAND: &str = "open_release_page";
    tracing::debug!(command = COMMAND, "command");
    service
        .open_release_page()
        .await
        .map_err(|error| service_error(COMMAND, error))
}
