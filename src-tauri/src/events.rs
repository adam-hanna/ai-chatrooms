//! Tauri events: the messages that the core sends to the UI (PRD 5, "Components").
//!
//! The UI listens with the typed wrappers in `src/core/events.ts`. Keep each event
//! name here equal to its name there.
//!
//! An event that the core sends before the UI listens is lost. Thus each event
//! must have a command that returns the same state. The UI listens first and then
//! calls the command.

use tauri::{AppHandle, Emitter, Runtime};

use crate::commands::AppInfo;
use crate::error::Result;

/// Sent once, when the startup of the core is complete. The payload is [`AppInfo`].
pub const CORE_READY: &str = "core://ready";

/// Sends the [`CORE_READY`] event to all windows.
///
/// # Errors
///
/// Returns an error when Tauri cannot send the event.
pub fn emit_core_ready<R: Runtime>(app: &AppHandle<R>, info: &AppInfo) -> Result<()> {
    app.emit(CORE_READY, info)?;
    Ok(())
}
