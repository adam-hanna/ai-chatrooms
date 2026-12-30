//! Commands of the in-app updater (`docs/design-updater.md`, section 4.2).
//!
//! Issue U1 gives each command of section 4.2. Two of them are real:
//! `get_update_status` (the build is not configured while `tauri.conf.json`
//! has no `plugins.updater`, section 3) and `set_update_settings` (the key
//! `settings.updates`, section 5.2). Each other command returns
//! "not implemented" (`internal`) until issue U5 builds the update service.
//! `delete_database_copies` is in `data.rs` (issue U2).
//!
//! No command sends a request, and no command takes a URL, a path or a
//! version to install from the UI. No bus tool reaches these commands. Each
//! command is desktop only (`docs/design-phone.md`, sections 5.1 to 5.3).

use tauri::{AppHandle, Runtime, State};

use super::support::{ready, store_error};
use crate::error::{CommandError, ErrorKind};
use crate::events;
use crate::model::{ConfirmWhen, UpdateSettings, UpdateStatus};
use crate::state::{Core, CoreState};
use crate::update::UPDATER_CONFIG_KEY;

/// The error of a command that a later issue builds.
fn not_implemented(command: &'static str) -> CommandError {
    tracing::debug!(command, "the command is not implemented yet");
    CommandError::new(ErrorKind::Internal, format!("not implemented: {command}"))
}

/// `true` when `tauri.conf.json` of this build has `plugins.updater`, with
/// the public key of the owner (section 3).
fn configured<R: Runtime>(app: &AppHandle<R>) -> bool {
    app.config().plugins.0.contains_key(UPDATER_CONFIG_KEY)
}

/// The state of the updater. It does not wait for the core.
///
/// # Errors
///
/// Returns no error now. The result type keeps the form of the other
/// commands.
#[tauri::command]
pub async fn get_update_status<R: Runtime>(
    app: AppHandle<R>,
    core: State<'_, CoreState>,
) -> Result<UpdateStatus, CommandError> {
    let version = app.package_info().version.to_string();
    Ok(get_update_status_with(version, configured(&app), core.current().as_deref()).await)
}

/// The body of [`get_update_status`]. With no core (the core starts, or its
/// start failed) and when the store read fails, `auto_check` is `false`: the
/// app cannot read the switch, so it sends no request (section 5.2).
pub async fn get_update_status_with(
    current_version: String,
    configured: bool,
    core: Option<&Core>,
) -> UpdateStatus {
    const COMMAND: &str = "get_update_status";
    tracing::debug!(command = COMMAND, "command");
    let auto_check = match core {
        Some(core) => match core.store().update_settings().await {
            Ok(settings) => settings.auto_check,
            Err(error) => {
                tracing::warn!(command = COMMAND, %error, "cannot read the update settings");
                UpdateSettings::OFF.auto_check
            }
        },
        None => UpdateSettings::OFF.auto_check,
    };
    UpdateStatus::idle(current_version, configured, auto_check)
}

/// The switch "Check for updates" (section 5.2). It keeps the skipped
/// version, and sends `update://changed` with the new state.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn set_update_settings<R: Runtime>(
    app: AppHandle<R>,
    core: State<'_, CoreState>,
    auto_check: bool,
) -> Result<(), CommandError> {
    const COMMAND: &str = "set_update_settings";
    let version = app.package_info().version.to_string();
    let status = set_update_settings_with(
        &*ready(&core, COMMAND).await?,
        version,
        configured(&app),
        auto_check,
    )
    .await?;
    if let Err(error) = events::emit_update_changed(&app, &status) {
        tracing::warn!(command = COMMAND, %error, "cannot send update://changed");
    }
    Ok(())
}

/// The body of [`set_update_settings`]. Returns the new state.
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn set_update_settings_with(
    core: &Core,
    current_version: String,
    configured: bool,
    auto_check: bool,
) -> Result<UpdateStatus, CommandError> {
    const COMMAND: &str = "set_update_settings";
    tracing::debug!(command = COMMAND, auto_check, "command");
    let store = core.store();
    let settings = UpdateSettings {
        auto_check,
        ..store
            .update_settings()
            .await
            .map_err(|error| store_error(COMMAND, error))?
    };
    store
        .set_update_settings(&settings)
        .await
        .map_err(|error| store_error(COMMAND, error))?;
    Ok(UpdateStatus::idle(current_version, configured, auto_check))
}

/// A check now. Refused when the switch is off or the build is not
/// configured. Issue U5 builds it.
///
/// # Errors
///
/// Until issue U5: "not implemented" (`internal`).
#[tauri::command]
pub async fn check_for_update() -> Result<(), CommandError> {
    Err(not_implemented("check_for_update"))
}

/// Starts the download of the offer. Issue U5 builds it.
///
/// # Errors
///
/// Until issue U5: "not implemented" (`internal`).
#[tauri::command]
pub async fn start_update() -> Result<(), CommandError> {
    Err(not_implemented("start_update"))
}

/// The answer to the question after the download: restart now, or when no
/// agent works. Issue U5 builds it.
///
/// # Errors
///
/// Until issue U5: "not implemented" (`internal`).
#[tauri::command]
pub async fn confirm_update(when: ConfirmWhen) -> Result<(), CommandError> {
    let _ = when;
    Err(not_implemented("confirm_update"))
}

/// Back to `Idle` from `Downloading`, `Confirm` or `Waiting`. The offer
/// stays. Issue U5 builds it.
///
/// # Errors
///
/// Until issue U5: "not implemented" (`internal`).
#[tauri::command]
pub async fn cancel_update() -> Result<(), CommandError> {
    Err(not_implemented("cancel_update"))
}

/// Hides the notice for this version. Issue U5 builds it.
///
/// # Errors
///
/// Until issue U5: "not implemented" (`internal`).
#[tauri::command]
pub async fn skip_update(version: String) -> Result<(), CommandError> {
    let _ = version;
    Err(not_implemented("skip_update"))
}

/// Removes `last_install` and `error`. Issue U5 builds it.
///
/// # Errors
///
/// Until issue U5: "not implemented" (`internal`).
#[tauri::command]
pub async fn dismiss_update_result() -> Result<(), CommandError> {
    Err(not_implemented("dismiss_update_result"))
}

/// Opens the constant release page with the opener plugin. Issue U5 builds
/// it.
///
/// # Errors
///
/// Until issue U5: "not implemented" (`internal`).
#[tauri::command]
pub async fn open_release_page() -> Result<(), CommandError> {
    Err(not_implemented("open_release_page"))
}
