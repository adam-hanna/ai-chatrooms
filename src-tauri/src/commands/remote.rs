//! Commands of the settings group "Remote access" of the computer
//! (`docs/design-phone.md`, sections 5.4, 8 and 9.1).
//!
//! Phone issue 1.1 builds the bodies: each one calls the handle of remote
//! access ([`RemoteAccess`]). Each command is desktop only: a phone cannot let in another phone, turn remote access on
//! or change its settings (section 5.4). No bus tool reaches these commands
//! (section 9.6).
//!
//! The commands do not wait for the core: they take the handle of remote
//! access ([`RemoteAccess`]), which the app keeps as Tauri state from its
//! start (`lib.rs`), so the page shows a state also when the core did not
//! start. Each change answers with the new state, and `remote://changed`
//! tells the window.

use aichatrooms_remote::view::{RemoteAccessChange, RemoteAccessView};
use tauri::State;

use crate::error::CommandError;
use crate::remote::RemoteAccess;

/// The state of remote access, for the settings page. It reads the login
/// item from the OS first, so the page shows what the OS says
/// (`docs/design-phone.md`, section 13.2; issue #624). It writes nothing.
///
/// # Errors
///
/// None today: with no service, the state says why.
#[tauri::command]
pub async fn get_remote_access(
    remote: State<'_, RemoteAccess>,
) -> Result<RemoteAccessView, CommandError> {
    Ok(remote.read_view().await)
}

/// One change of the settings of remote access. Returns the new state.
///
/// # Errors
///
/// `unavailable` before the core is ready; `invalid` or `conflict` for a
/// change that is not valid now (for example "start at login" while remote
/// access is off); `io` when the file was not written. A refused question
/// of the OS is no error: the state does not change.
#[tauri::command]
pub async fn set_remote_access(
    remote: State<'_, RemoteAccess>,
    change: RemoteAccessChange,
) -> Result<RemoteAccessView, CommandError> {
    remote.change(change).await
}

/// Starts a pairing: a new code for 5 minutes (section 8.1). Returns the
/// state with the live pairing.
///
/// # Errors
///
/// `unavailable` before the core is ready, `conflict` while remote access
/// is not on.
#[tauri::command]
pub async fn begin_pairing(
    remote: State<'_, RemoteAccess>,
) -> Result<RemoteAccessView, CommandError> {
    remote.begin_pairing().await
}

/// Ends the live pairing: the page closed, or the user cancelled it.
///
/// # Errors
///
/// `unavailable` before the core is ready.
#[tauri::command]
pub async fn cancel_pairing(
    remote: State<'_, RemoteAccess>,
) -> Result<RemoteAccessView, CommandError> {
    remote.cancel_pairing().await
}

/// Removes a paired phone by its short key ([`PairedPhone::key`]), or by
/// its full key when two phones have the same short key. The core writes
/// the file, then closes the connection of the phone (section 8.4).
///
/// [`PairedPhone::key`]: aichatrooms_remote::view::PairedPhone
///
/// # Errors
///
/// `unavailable` before the core is ready; `invalid` for a key that
/// matches no phone or more than one.
#[tauri::command]
pub async fn revoke_phone(
    remote: State<'_, RemoteAccess>,
    key: String,
) -> Result<RemoteAccessView, CommandError> {
    remote.revoke_phone(&key).await
}
