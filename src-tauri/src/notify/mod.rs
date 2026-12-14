//! Desktop notifications (`docs/design-m4.md`, section 10; PRD 7.5, 11.8;
//! decision 6).
//!
//! Issue 0.1b (#314) makes this module with the one contract that the
//! commands need: [`Notices`], which `Core::notices` gives to
//! `send_test_notification`. Issue 4.2 fills the module: the `Notifier` that
//! wraps the `EventSink` of the core, `rules::decide`, and `desktop.rs`. It
//! gives the real [`Notices`] to the core with `CoreParts::with_notices` in
//! `state::start`. Until then the core has [`NoNotices`], and the command
//! returns `NotImplemented`.
//!
//! No provider name in this module (`tests/architecture.rs`).

use async_trait::async_trait;

/// An error of a notice.
#[derive(Debug, thiserror::Error)]
pub enum NotifyError {
    /// Issue 4.2 did not build the notices yet.
    #[error("the notices are not built yet")]
    NotBuilt,
    /// The desktop refused the notice, or the permission of the OS is off.
    /// The text holds no body, path or input (section 10).
    #[error("the notice failed: {0}")]
    Desktop(String),
}

/// The notices that a command sends itself (section 10).
#[async_trait]
pub trait Notices: Send + Sync {
    /// "Send a test notification": one notice with the text "Notifications
    /// work", also when the main window is focused. It asks for the
    /// permission of the OS at the first call.
    async fn send_test(&self) -> Result<(), NotifyError>;
}

/// The notices of a core with no notifier: each call gives
/// [`NotifyError::NotBuilt`].
#[derive(Debug, Default, Clone, Copy)]
pub struct NoNotices;

#[async_trait]
impl Notices for NoNotices {
    async fn send_test(&self) -> Result<(), NotifyError> {
        Err(NotifyError::NotBuilt)
    }
}
