//! Commands of the settings group "Notifications" (`docs/design-m4.md`,
//! sections 9 and 10; PRD 7.5, 11.8; decision 6).
//!
//! The settings are the `app_meta` key of section 4.3: the commands read
//! and write it through the store. The notifier reads them at each notice,
//! so a change applies to the next notice. `send_test_notification` calls
//! `Core::notices` (`notify::Notices`): the notifier that `state::start`
//! gives to the core. A denied permission of the OS gives the error kind
//! `invalid` (the user can turn it on), a failed post `unavailable`, and a
//! core with no notifier (a test core) `internal`.
//!
//! Each command waits for the core and calls a plain function `<name>_with`
//! that takes the [`Core`]. Tests with no Tauri runtime call that function.

use tauri::State;

use super::support::{ready, store_error};
use crate::error::{CommandError, ErrorKind};
use crate::events::DataPart;
use crate::model::NotificationSettings;
use crate::notify::NotifyError;
use crate::state::{Core, CoreState};

/// The notification settings.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn get_notification_settings(
    core: State<'_, CoreState>,
) -> Result<NotificationSettings, CommandError> {
    get_notification_settings_with(&*ready(&core, "get_notification_settings").await?).await
}

/// The body of [`get_notification_settings`].
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn get_notification_settings_with(
    core: &Core,
) -> Result<NotificationSettings, CommandError> {
    const COMMAND: &str = "get_notification_settings";
    tracing::debug!(command = COMMAND, "command");
    core.store()
        .notification_settings()
        .await
        .map_err(|error| store_error(COMMAND, error))
}

/// Writes the notification settings. The notifier reads them at each
/// notice.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn set_notification_settings(
    core: State<'_, CoreState>,
    settings: NotificationSettings,
) -> Result<(), CommandError> {
    set_notification_settings_with(&*ready(&core, "set_notification_settings").await?, settings)
        .await
}

/// The body of [`set_notification_settings`].
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn set_notification_settings_with(
    core: &Core,
    settings: NotificationSettings,
) -> Result<(), CommandError> {
    const COMMAND: &str = "set_notification_settings";
    tracing::debug!(command = COMMAND, "command");
    core.store()
        .set_notification_settings(&settings)
        .await
        .map_err(|error| store_error(COMMAND, error))?;
    core.data_changed(DataPart::Notifications);
    Ok(())
}

/// Sends one test notification, also when the window has the focus
/// (section 10).
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn send_test_notification(core: State<'_, CoreState>) -> Result<(), CommandError> {
    send_test_notification_with(&*ready(&core, "send_test_notification").await?).await
}

/// The body of [`send_test_notification`].
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn send_test_notification_with(core: &Core) -> Result<(), CommandError> {
    const COMMAND: &str = "send_test_notification";
    tracing::debug!(command = COMMAND, "command");
    match core.notices().send_test().await {
        Ok(()) => Ok(()),
        Err(error) => {
            let kind = match &error {
                // The user can turn the permission on.
                NotifyError::Denied => ErrorKind::Invalid,
                NotifyError::Desktop(_) => ErrorKind::Unavailable,
                NotifyError::NotBuilt => ErrorKind::Internal,
            };
            tracing::warn!(command = COMMAND, %error, "the test notification failed");
            Err(CommandError::new(kind, error.to_string()))
        }
    }
}
