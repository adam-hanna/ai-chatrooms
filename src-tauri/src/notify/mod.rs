//! Desktop notifications (`docs/design-m4.md`, section 10; PRD 7.5, 11.8;
//! decision 6).
//!
//! - [`Notifier`] (`notifier.rs`) wraps the `EventSink` of the core. It
//!   passes each event on, and gives the IDs of the events of the table of
//!   section 10 to its task. It is also the [`Notices`] of the core, which
//!   `send_test_notification` calls through `Core::notices`.
//! - [`rules`] decides which event gives a notice, merges the notices of
//!   one room and kind for 10 s, and makes the text: only the room name,
//!   the agent name and the kind.
//! - [`desktop`] holds the Rust side of the notification plugin and the
//!   focus check of the main window, behind the trait [`Desktop`].
//!
//! `state::start` makes the notifier with the store of the core and gives it
//! to the core with `CoreParts::with_notices`. A core with no notifier (the
//! tests of the commands) has [`NoNotices`], and the command returns an
//! internal error.
//!
//! No provider name in this module (`tests/architecture.rs`).

pub mod desktop;
mod notifier;
pub mod rules;

pub use desktop::{Desktop, Permission, TauriDesktop};
pub use notifier::{Notifier, NotifierOptions, TEST_TEXT};

use async_trait::async_trait;

/// An error of a notice.
#[derive(Debug, thiserror::Error)]
pub enum NotifyError {
    /// The core has no notifier (a core of a test, built with
    /// `CoreParts::new` and no `with_notices`).
    #[error("this core has no notifier")]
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
