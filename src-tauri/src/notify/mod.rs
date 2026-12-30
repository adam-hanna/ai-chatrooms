//! Desktop notifications (`docs/design-m4.md`, section 10; PRD 7.5, 11.8;
//! decision 6).
//!
//! - [`Notifier`] (`notifier.rs`) wraps the `EventSink` of the core. It
//!   passes each event on, and gives the IDs of the events of the table of
//!   section 10 to its task. It is also the [`Notices`] of the core, which
//!   `send_test_notification` calls through `Core::notices`.
//! - [`rules`] decides which event gives a notice, merges the notices of
//!   one room and kind for 10 s, and makes the text: the room name and the
//!   kind, and for some kinds the name of one agent, a count or the names of
//!   the guardrails.
//! - [`desktop`] holds the Rust side of the notification plugin and the
//!   focus check of the main window, behind the trait [`Desktop`].
//!
//! - [`PhoneNotices`]: the hook of the phones (`docs/design-phone.md`,
//!   section 17). The notifier gives each notice that the rules decide also
//!   to the phones, before the rule about the window in front. Remote access
//!   sets it with [`Notices::set_phone_notices`] (issue 2.1).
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
pub use notifier::{Notifier, NotifierOptions, StartState, TEST_TEXT};
pub use rules::NoticeDraft;

use std::sync::Arc;

use async_trait::async_trait;

/// An error of a notice. The text of each one is a sentence that the UI
/// can show; it holds no body, path or input (section 10).
#[derive(Debug, thiserror::Error)]
pub enum NotifyError {
    /// The core has no notifier (a core of a test, built with
    /// `CoreParts::new` and no `with_notices`).
    #[error("This core has no notifier.")]
    NotBuilt,
    /// The permission of the OS is off. The user can turn it on.
    #[error(
        "The OS does not permit notifications from the app. Turn them on in the \
         notification settings of the OS, then try again."
    )]
    Denied,
    /// The desktop did not take the notice.
    #[error("The app could not show the notification: {0}.")]
    Desktop(String),
}

/// The notices that a command sends itself (section 10), and the stop of
/// the notifier.
#[async_trait]
pub trait Notices: Send + Sync {
    /// "Send a test notification": one notice with the text "Notifications
    /// work", also when the main window is focused. It asks for the
    /// permission of the OS at the first call.
    async fn send_test(&self) -> Result<(), NotifyError>;

    /// Stops the notifier: `Core::shutdown` calls it first, so that its
    /// task ends before the wait for the tasks of the core.
    fn close(&self) {}

    /// Phone issue 0.2 (`docs/design-phone.md`, section 17): the phones
    /// that get each notice that the rules decide, also while the main
    /// window has the focus. `None` removes them. A core with no notifier
    /// ignores the call.
    fn set_phone_notices(&self, phones: Option<Arc<dyn PhoneNotices>>) {
        let _ = phones;
    }
}

/// The phones of remote access (`docs/design-phone.md`, section 17). The
/// notifier gives each notice that the rules decide to [`Self::notice`],
/// before the rule "no notice while the main window is in front", which
/// applies only to the computer. So the rules exist one time. The notice
/// holds IDs only; the receiver reads the room name and the agent name, and
/// never a message body, a tool input or a path.
pub trait PhoneNotices: Send + Sync {
    /// One notice. The task of the notifier calls it, so it must not wait.
    fn notice(&self, draft: &NoticeDraft);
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
