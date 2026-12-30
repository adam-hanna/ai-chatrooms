//! The login item of the app, as the page of remote access shows it
//! (`docs/design-phone.md`, section 13.2; issue #624).
//!
//! **The OS is the record.** The page shows what the OS says, not what the
//! app wrote. The service reads the login item when the page reads its
//! state ([`super::RemoteAccess::read_view`]) and after each change. When
//! the OS says another value than the settings of the app, the settings in
//! memory follow the OS, also from "on" to "off" and from "off" to "on".
//! The file gets the value at its next write. No rule of the app acts on
//! the value of the file: it only fills the switch when the OS does not
//! answer.
//!
//! **Only a change of the user writes.** The service writes the login item
//! only for a change at the computer: the switch "Start at login", and
//! "Turn off" and "Reset" there (the switch turns off with remote access,
//! section 13.2). A start of the app, a "Turn on", another setting, a
//! "Turn off" from a phone and a read write nothing. So the app never adds
//! again an item that the user removed in the settings of the OS.
//!
//! **An OS that does not answer.** The page then says so, the switch shows
//! the last value that the app knows, and the switch still works. Nothing
//! is written for it.
//!
//! Each call of the OS runs in a blocking task with no lock held, with the
//! time limit of `crate::background::autostart::LIMIT`.

use std::sync::Arc;

use super::{Known, Service};
use crate::error::{CommandError, ErrorKind};

/// What the service knows of the login item.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum LoginSeen {
    /// No read yet in this run, or a change of the user is under way.
    #[default]
    NotRead,
    /// The OS said this at the last read.
    Said(bool),
    /// The OS did not answer the last read.
    NoAnswer,
}

/// The answer of the switch when the OS did not take the change.
pub const NOT_CHANGED: &str = "Your computer did not change the login item. Try again, or change it in the settings of your computer.";

impl Service {
    /// The value of the switch and the mark "unknown" for the view.
    /// `checked`: the settings in memory are the stored ones.
    pub(crate) fn login_view(seen: LoginSeen, checked: bool, in_settings: bool) -> (bool, bool) {
        match seen {
            LoginSeen::Said(on) => (on, false),
            LoginSeen::NoAnswer => (checked && in_settings, true),
            LoginSeen::NotRead => (checked && in_settings, false),
        }
    }

    /// Reads the login item from the OS and keeps the answer. The settings
    /// in memory follow the OS. A change of the user that began after the
    /// start of this read wins: this read then keeps nothing. Returns
    /// `true` when the view changed. With no OS side, it does nothing.
    pub(crate) async fn read_login(self: &Arc<Self>) -> bool {
        let Some(os) = self.os() else {
            return false;
        };
        let epoch = self.lock().login_epoch;
        let read = tokio::task::spawn_blocking(move || os.login_item()).await;
        let seen = match read {
            Ok(None) => return false,
            Ok(Some(Ok(on))) => LoginSeen::Said(on),
            Ok(Some(Err(error))) => {
                tracing::warn!(%error, "the OS did not say if the app starts at login");
                LoginSeen::NoAnswer
            }
            Err(error) => {
                tracing::warn!(%error, "the read of the login item ended with a fault");
                LoginSeen::NoAnswer
            }
        };
        let mut st = self.lock();
        if st.login_epoch != epoch {
            return false;
        }
        let checked = st.known != Known::Unchecked;
        let before = Self::login_view(st.login, checked, st.settings.start_at_login);
        st.login = seen;
        if let LoginSeen::Said(on) = seen
            && checked
        {
            st.settings.start_at_login = on;
        }
        Self::login_view(st.login, checked, st.settings.start_at_login) != before
    }

    /// The start of a change of the user: a read that began before it keeps
    /// nothing, and the view shows the settings until the next read.
    fn begin_login_change(&self) {
        let mut st = self.lock();
        st.login_epoch = st.login_epoch.wrapping_add(1);
        st.login = LoginSeen::NotRead;
    }

    /// Writes the login item for the switch "Start at login". The caller
    /// holds `op`. `Ok(false)`: this side has no login item.
    ///
    /// # Errors
    ///
    /// `io` with [`NOT_CHANGED`] when the OS did not take the change. The
    /// view then shows what the OS says.
    pub(crate) async fn write_login(self: &Arc<Self>, on: bool) -> Result<bool, CommandError> {
        let Some(os) = self.os() else {
            return Ok(false);
        };
        self.begin_login_change();
        let written = tokio::task::spawn_blocking(move || os.set_login_item(on)).await;
        let result = match written {
            Ok(None) => return Ok(false),
            Ok(Some(Ok(()))) => Ok(true),
            Ok(Some(Err(error))) => {
                tracing::warn!(on, %error, "the login item of the app did not change");
                Err(CommandError::new(ErrorKind::Io, NOT_CHANGED))
            }
            Err(error) => {
                tracing::warn!(on, %error, "the write of the login item ended with a fault");
                Err(CommandError::new(ErrorKind::Io, NOT_CHANGED))
            }
        };
        if result.is_err() {
            self.read_login().await;
        }
        result
    }

    /// The part of "Turn off" and "Reset" at the computer for the login
    /// item: the switch turns off with remote access (section 13.2). It
    /// runs in a task of its own, so the "Turn off" acts at once.
    pub(crate) fn remove_login_after_off(self: &Arc<Self>) {
        let Some(os) = self.os() else {
            return;
        };
        self.begin_login_change();
        let inner = Arc::clone(self);
        drop(tokio::spawn(async move {
            match tokio::task::spawn_blocking(move || os.set_login_item(false)).await {
                Ok(Some(Err(error))) => tracing::warn!(
                    %error,
                    "the login item stays after the turn off of remote access"
                ),
                Err(error) => tracing::warn!(
                    %error,
                    "the removal of the login item ended with a fault"
                ),
                Ok(_) => {}
            }
            if inner.read_login().await {
                inner.emit();
            }
        }));
    }
}
