//! The desktop side of the notices (`docs/design-m4.md`, section 10): the
//! Rust side of `tauri-plugin-notification` and the focus check of the main
//! window, behind the trait [`Desktop`]. Tests give a recording stand-in.
//!
//! Each call can wait (the focus check runs on the main thread of the
//! app), so the notifier calls them in a blocking task with a time limit,
//! never in `EventSink::emit`.
//!
//! The permission. On macOS, Windows and Linux, the plugin (2.8) does not
//! ask the OS: `permission_state` and `request_permission` give `Granted`
//! with no prompt. The OS itself decides at the first notice that the app
//! posts. When the user denied it, the OS drops the notice, and the plugin
//! does not report it (it posts on a task of its own). The app thus cannot
//! see a denial on the desktop; it calls the permission check one time,
//! before the first notice, so that a plugin that reports a denial stops
//! the notices.

use tauri::plugin::PermissionState;
use tauri::{AppHandle, Manager, Runtime};

/// The permission of the OS for the notices of the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Permission {
    Granted,
    Denied,
    /// The OS asks the user at the request.
    Ask,
}

/// The desktop calls of the notifier. Each call can wait.
pub trait Desktop: Send + Sync + 'static {
    /// `true` when the main window has the focus. An error is `false`.
    fn is_focused(&self) -> bool;

    /// The permission of the OS now.
    ///
    /// # Errors
    ///
    /// Returns the text of the error of the plugin.
    fn permission(&self) -> Result<Permission, String>;

    /// Asks the OS for the permission (one time in each run of the app).
    ///
    /// # Errors
    ///
    /// Returns the text of the error of the plugin.
    fn request_permission(&self) -> Result<Permission, String>;

    /// Shows one notice with `text` as its body. The title is the product
    /// name (`productName` of `tauri.conf.json`).
    ///
    /// # Errors
    ///
    /// Returns the text of the error of the plugin.
    fn show(&self, text: &str) -> Result<(), String>;
}

/// The desktop of the app: the notification plugin and the main window.
pub struct TauriDesktop<R: Runtime> {
    app: AppHandle<R>,
}

impl<R: Runtime> TauriDesktop<R> {
    /// The desktop of `app`. The app must have the notification plugin
    /// (`lib.rs`); without it each call fails with an error, never a panic.
    pub fn new(app: AppHandle<R>) -> Self {
        Self { app }
    }

    fn plugin(
        &self,
    ) -> Result<tauri::State<'_, tauri_plugin_notification::Notification<R>>, String> {
        self.app
            .try_state::<tauri_plugin_notification::Notification<R>>()
            .ok_or_else(|| "the notification plugin is not installed".to_owned())
    }
}

fn permission_of(state: PermissionState) -> Permission {
    match state {
        PermissionState::Granted => Permission::Granted,
        PermissionState::Denied => Permission::Denied,
        PermissionState::Prompt | PermissionState::PromptWithRationale => Permission::Ask,
    }
}

impl<R: Runtime> Desktop for TauriDesktop<R> {
    fn is_focused(&self) -> bool {
        self.app
            .get_webview_window(crate::MAIN_WINDOW)
            .and_then(|window| window.is_focused().ok())
            .unwrap_or(false)
    }

    fn permission(&self) -> Result<Permission, String> {
        self.plugin()?
            .permission_state()
            .map(permission_of)
            .map_err(|error| error.to_string())
    }

    fn request_permission(&self) -> Result<Permission, String> {
        self.plugin()?
            .request_permission()
            .map(permission_of)
            .map_err(|error| error.to_string())
    }

    fn show(&self, text: &str) -> Result<(), String> {
        self.plugin()?
            .builder()
            .body(text)
            .show()
            .map_err(|error| error.to_string())
    }
}
