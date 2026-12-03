//! Tauri commands: the requests that the UI sends to the core (PRD 5, "Components").
//!
//! To add a command:
//!
//! 1. Write the function here, or in a new file for its area. It returns
//!    `Result<T, CommandError>`.
//! 2. Add its name to `src/command_list.rs`, one name on each line, in
//!    alphabetical order. That file is the only list of commands. `build.rs`
//!    makes the `allow-<command>` permission and grants it to the main window
//!    in the generated `capabilities/commands.json`. [`handler`] registers it.
//!    You edit no other list in Rust.
//! 3. Give each new payload type `#[cfg_attr(test, derive(ts_rs::TS), ts(export))]`.
//!    `cargo test` then writes its file in `src/bindings/`. Commit that file.
//! 4. Add the name to `COMMANDS` in `src/core/commands.ts` and write a typed
//!    wrapper there. A frontend test fails when the names do not agree.
//! 5. Test the command through the IPC layer, as `tests/ipc.rs` does. The test
//!    `each_listed_command_is_registered_and_granted` already covers the
//!    registration and the grant of each listed command.

use serde::Serialize;
use tauri::{Runtime, State, ipc::Invoke};

use crate::error::CommandError;
use crate::state::CoreState;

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
    tracing::debug!("command app_info");
    let result = async { core.ready().await?.app_info().await }.await;
    result.map_err(|error| {
        tracing::warn!(%error, "command app_info failed");
        CommandError::from(error)
    })
}

/// Makes [`COMMAND_NAMES`] and [`handler`] from the list in `command_list.rs`.
macro_rules! command_list {
    ($($name:ident),* $(,)?) => {
        /// The names of all commands, from `src/command_list.rs`.
        pub const COMMAND_NAMES: &[&str] = &[$(stringify!($name)),*];

        /// Returns the invoke handler with all commands of the app.
        pub fn handler<R: Runtime>() -> impl Fn(Invoke<R>) -> bool + Send + Sync + 'static {
            tauri::generate_handler![$($name),*]
        }
    };
}

include!("command_list.rs");
