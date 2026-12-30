//! Commands of the settings group "Remote access" of the computer
//! (`docs/design-phone.md`, sections 5.4, 8 and 9.1).
//!
//! Phone issue 0.2 gives each command as a stub: it returns "not
//! implemented" (`internal`). Issue 1.1 builds the bodies. Each command is
//! desktop only: a phone cannot let in another phone, turn remote access on
//! or change its settings (section 5.4). No bus tool reaches these commands
//! (section 9.6).
//!
//! The commands do not wait for the core: remote access keeps its own state,
//! which the page shows also when the core did not start. Each change
//! answers with the new state, and `remote://changed` tells the window.

use aichatrooms_remote::view::{RemoteAccessChange, RemoteAccessView};

use super::support::not_implemented;
use crate::error::CommandError;

/// The state of remote access, for the settings page.
///
/// # Errors
///
/// Until issue 1.1: "not implemented" (`internal`).
#[tauri::command]
pub async fn get_remote_access() -> Result<RemoteAccessView, CommandError> {
    Err(not_implemented("get_remote_access"))
}

/// One change of the settings of remote access. Returns the new state.
///
/// # Errors
///
/// Until issue 1.1: "not implemented" (`internal`).
#[tauri::command]
pub async fn set_remote_access(
    change: RemoteAccessChange,
) -> Result<RemoteAccessView, CommandError> {
    let _ = change;
    Err(not_implemented("set_remote_access"))
}

/// Starts a pairing: a new code for 5 minutes (section 8.1). Returns the
/// state with the live pairing.
///
/// # Errors
///
/// Until issue 1.1: "not implemented" (`internal`).
#[tauri::command]
pub async fn begin_pairing() -> Result<RemoteAccessView, CommandError> {
    Err(not_implemented("begin_pairing"))
}

/// Ends the live pairing: the page closed, or the user cancelled it.
///
/// # Errors
///
/// Until issue 1.1: "not implemented" (`internal`).
#[tauri::command]
pub async fn cancel_pairing() -> Result<RemoteAccessView, CommandError> {
    Err(not_implemented("cancel_pairing"))
}

/// Removes a paired phone by its short key ([`PairedPhone::key`]), and
/// closes its connection (section 8.4).
///
/// [`PairedPhone::key`]: aichatrooms_remote::view::PairedPhone
///
/// # Errors
///
/// Until issue 1.1: "not implemented" (`internal`).
#[tauri::command]
pub async fn revoke_phone(key: String) -> Result<RemoteAccessView, CommandError> {
    let _ = key;
    Err(not_implemented("revoke_phone"))
}
