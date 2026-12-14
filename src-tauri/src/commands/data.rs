//! Commands of the settings group "Data" and of the room actions Export and
//! Delete room (`docs/design-m4.md`, sections 8 and 9; PRD 11.8, 12).
//!
//! No command takes a path from the UI to write: the core opens the save
//! panel itself (section 6.5). Issue 4.1 builds each command of this file;
//! until then each one returns `NotImplemented` (the error kind `internal`).
//!
//! Each command waits for the core and calls a plain function `<name>_with`
//! that takes the [`Core`]. Tests with no Tauri runtime call that function.

use tauri::State;

use super::support::{ready, store_error};
use crate::error::CommandError;
use crate::model::{DataInfo, ExportFormat, ExportReceipt, RoomId};
use crate::state::{Core, CoreState};
use crate::store::StoreError;

/// The paths and the size of the data (section 9, the group "Data").
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn get_data_info(core: State<'_, CoreState>) -> Result<DataInfo, CommandError> {
    get_data_info_with(&*ready(&core, "get_data_info").await?).await
}

/// The body of [`get_data_info`].
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn get_data_info_with(core: &Core) -> Result<DataInfo, CommandError> {
    const COMMAND: &str = "get_data_info";
    tracing::debug!(command = COMMAND, "command");
    let _ = core;
    Err(store_error(COMMAND, StoreError::NotImplemented))
}

/// "Show in Finder" for the database or the log folder. `which` is
/// `"database"` or `"logs"`. The core uses the Rust side of the opener
/// plugin; the webview gets no opener permission (section 9).
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn reveal_data_dir(
    core: State<'_, CoreState>,
    which: String,
) -> Result<(), CommandError> {
    reveal_data_dir_with(&*ready(&core, "reveal_data_dir").await?, which).await
}

/// The body of [`reveal_data_dir`].
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn reveal_data_dir_with(core: &Core, which: String) -> Result<(), CommandError> {
    const COMMAND: &str = "reveal_data_dir";
    tracing::debug!(command = COMMAND, "command");
    let _ = (core, which);
    Err(store_error(COMMAND, StoreError::NotImplemented))
}

/// Exports a room as Markdown or JSON (section 8.2). The core opens the
/// save panel. `None`: the user cancelled.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn export_room(
    core: State<'_, CoreState>,
    room_id: RoomId,
    format: ExportFormat,
) -> Result<Option<ExportReceipt>, CommandError> {
    export_room_with(&*ready(&core, "export_room").await?, room_id, format).await
}

/// The body of [`export_room`].
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn export_room_with(
    core: &Core,
    room_id: RoomId,
    format: ExportFormat,
) -> Result<Option<ExportReceipt>, CommandError> {
    const COMMAND: &str = "export_room";
    tracing::debug!(command = COMMAND, room = %room_id, "command");
    let _ = (core, format);
    Err(store_error(COMMAND, StoreError::NotImplemented))
}

/// Deletes a closed room (section 8.3): `SupervisorHandle::forget_room`,
/// then `HubCommand::DeleteRoom`, then the scratch folders of its members.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn delete_room(core: State<'_, CoreState>, room_id: RoomId) -> Result<(), CommandError> {
    delete_room_with(&*ready(&core, "delete_room").await?, room_id).await
}

/// The body of [`delete_room`].
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn delete_room_with(core: &Core, room_id: RoomId) -> Result<(), CommandError> {
    const COMMAND: &str = "delete_room";
    tracing::debug!(command = COMMAND, room = %room_id, "command");
    let _ = core;
    Err(store_error(COMMAND, StoreError::NotImplemented))
}
