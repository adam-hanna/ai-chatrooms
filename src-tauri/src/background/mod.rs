//! The life of the desktop app while remote access is on: the tray, the
//! close of the window, the start at login and the stay awake
//! (`docs/design-phone.md`, section 13).
//!
//! Phone issue 0.2 gives the hooks that `lib.rs` calls. Each one is a stub
//! that keeps the behaviour of today: a close of the window ends the app,
//! the app has no tray, and a click on the icon in the Dock does nothing
//! more than today. Issue 2.3 builds them. `ends_core` in `lib.rs` stays the
//! one place for the rule of the end of the core.
//!
//! No provider name in this module (`tests/architecture.rs`).

use tauri::{App, AppHandle, RunEvent, Runtime, Window};

/// What a close of the main window does (`docs/design-phone.md`, section
/// 13.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseAction {
    /// The window closes, and the app ends, as today.
    Close,
    /// The window hides. The core, the agents and the phones go on.
    Hide,
}

/// The setup of the app: the tray and the start at login (sections 13.1
/// and 13.2). Stub: it does nothing.
pub fn on_setup<R: Runtime>(app: &App<R>) {
    let _ = app;
}

/// A close request of `window`. Stub: [`CloseAction::Close`], as today.
pub fn on_close<R: Runtime>(window: &Window<R>) -> CloseAction {
    let _ = window;
    CloseAction::Close
}

/// Each run event of the app. `lib.rs` calls it before the rule of the end
/// of the core (`ends_core`). Stub: it does nothing.
///
/// The event of a click on the icon in the Dock (`RunEvent::Reopen`) exists
/// only on macOS. `tests/architecture.rs` permits no `cfg(target_os)` here
/// or in `lib.rs`, so issue 2.3 gets the flag of that event from
/// `process/platform.rs` and calls [`on_reopen`].
pub fn on_run_event<R: Runtime>(app: &AppHandle<R>, event: &RunEvent) {
    let _ = (app, event);
}

/// macOS: a click on the icon in the Dock (section 13.1). Stub: it does
/// nothing.
pub fn on_reopen<R: Runtime>(app: &AppHandle<R>, has_visible_windows: bool) {
    let _ = (app, has_visible_windows);
}
