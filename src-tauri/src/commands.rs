//! Tauri commands: the requests that the UI sends to the core (PRD 5, "Components").
//!
//! To add a command:
//!
//! 1. Write the function here. It returns `Result<T, CommandError>`.
//! 2. Add it to [`handler`].
//! 3. Add its name to `COMMANDS` in `build.rs`.
//! 4. Grant `allow-<command-name>` in `capabilities/main.json`.
//! 5. Derive `ts_rs::TS` on new payload types, add them to the bindings test in
//!    `lib.rs`, and write a typed wrapper in `src/core/commands.ts`.

use serde::Serialize;
use tauri::{Runtime, State, ipc::Invoke};

use crate::error::CommandError;
use crate::state::CoreState;

/// The facts about the app that the UI shows. The `core://ready` event carries
/// the same value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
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
    tracing::debug!("command app_info");
    let result = async { core.ready().await?.app_info().await }.await;
    result.map_err(|error| {
        tracing::warn!(%error, "command app_info failed");
        CommandError::from(error)
    })
}

/// Returns the invoke handler with all commands of the app.
pub fn handler<R: Runtime>() -> impl Fn(Invoke<R>) -> bool + Send + Sync + 'static {
    tauri::generate_handler![app_info]
}
