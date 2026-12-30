//! Commands about the app itself.

use serde::Serialize;
use tauri::State;

use super::support::{core_error, ready};
use crate::error::CommandError;
use crate::state::{Core, CoreState};

/// The facts about the app that the UI shows. The `core://ready` event carries
/// the same value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    /// The product name from `tauri.conf.json`.
    pub name: String,
    /// The version of the app.
    pub version: String,
    /// The version of the last database migration that is applied.
    pub schema_version: i64,
}

/// Returns the facts about the app. Waits until the core has started.
///
/// # Errors
///
/// Returns a [`CommandError`] when the core did not start or the database fails.
#[tauri::command]
pub async fn app_info(core: State<'_, CoreState>) -> Result<AppInfo, CommandError> {
    app_info_with(&*ready(&core, "app_info").await?).await
}

/// The body of [`app_info`]. Remote access calls it for a phone
/// (`docs/design-phone.md`, section 4.2).
///
/// # Errors
///
/// Returns a [`CommandError`] when the database fails.
pub async fn app_info_with(core: &Core) -> Result<AppInfo, CommandError> {
    const COMMAND: &str = "app_info";
    tracing::debug!(command = COMMAND, "command");
    core.app_info()
        .await
        .map_err(|error| core_error(COMMAND, error))
}
