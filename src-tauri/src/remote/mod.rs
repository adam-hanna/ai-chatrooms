//! Remote access for the phone app (`docs/design-phone.md`, sections 4.1, 9
//! and 13).
//!
//! Phone issue 0.2 gives the contract that the core calls; each part is a
//! stub that keeps the behaviour of today:
//!
//! - [`settings`]: the read of `<data dir>/remote.json` before the core is
//!   known (`state::start`). Issue 1.1 reads and checks the file
//!   (section 9.2). Until then remote access is always off.
//! - [`RemoteService`]: it starts after the core is ready (`state::launch`),
//!   and `Core::shutdown` stops it first, in at most [`STOP_LIMIT`]
//!   (section 13.1). Issue 1.1 builds its state machine, the endpoint and
//!   the pairing; issue 2.1 builds the bridge, which adds the lanes of each
//!   phone to `Core::fanout` and the notices of the phones to
//!   `Notices::set_phone_notices`.
//!
//! The rules of section 4.2: this module never writes to the store and never
//! calls the hub or the supervisor; it calls the bodies of the commands
//! (`commands::<name>_with`), as the window does. `tests/architecture.rs`
//! checks it. It has no provider name. A failure of remote access never
//! fails the start of the core. This feature starts no program.

use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aichatrooms_remote::view::RemoteState;

use crate::state::Core;

/// The most time that the shutdown of the core gives to the stop of remote
/// access, inside the 5 s of the shutdown (`docs/design-phone.md`, section
/// 13.1).
pub const STOP_LIMIT: Duration = Duration::from_millis(500);

/// The most time of [`settings`] at the start of the app. A read that does
/// not end in time means "off".
pub const SETTINGS_LIMIT: Duration = Duration::from_secs(2);

/// What the start of the app knows about remote access before the core is
/// known (`docs/design-phone.md`, sections 9.1 and 13.2). Issue 1.1 adds
/// the fields that it needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct RemoteSettings {
    /// The user turned remote access on, and the file passed its check.
    pub on: bool,
}

impl RemoteSettings {
    /// Remote access is off: no file, a file that cannot be read, or a
    /// file that fails its check (section 9.2).
    pub const OFF: Self = Self { on: false };
}

/// Reads the settings of remote access from `<data_dir>/remote.json`.
///
/// Stub of phone issue 0.2: it reads nothing and gives [`RemoteSettings::OFF`].
/// Issue 1.1 reads and checks the file (section 9.2). It never fails: each
/// fault means "off", with the reason for the page. The caller gives it a
/// time limit ([`SETTINGS_LIMIT`]).
pub async fn settings(data_dir: &Path) -> RemoteSettings {
    let _ = data_dir;
    RemoteSettings::OFF
}

/// Remote access: the endpoint, the pairing and the phones
/// (`docs/design-phone.md`, sections 7 to 10).
///
/// Stub of phone issue 0.2: it starts nothing, and its state is always
/// [`RemoteState::Off`]. No endpoint, no socket, no lookup and no relay
/// exist (section 10, "Off means off").
#[derive(Debug)]
pub struct RemoteService {
    state: Mutex<RemoteState>,
}

impl RemoteService {
    /// Starts remote access after the core is ready. It never waits for
    /// the network or for the key store: that work runs in tasks of its own
    /// (section 9.4). It holds no strong reference to the core, so that the
    /// core and the service do not keep each other alive.
    pub fn start(core: &Arc<Core>, settings: RemoteSettings) -> Arc<Self> {
        let _ = core;
        if settings.on {
            tracing::info!(
                "remote access is on in its settings, but this build has no remote access yet; it stays off"
            );
        } else {
            tracing::debug!("remote access is off");
        }
        Arc::new(Self {
            state: Mutex::new(RemoteState::Off),
        })
    }

    /// The state for the settings page.
    pub fn state(&self) -> RemoteState {
        self.lock().clone()
    }

    /// Stops remote access: each phone connection closes and the endpoint
    /// ends (section 7.3). `Core::shutdown` calls it first and gives it
    /// [`STOP_LIMIT`].
    pub async fn stop(&self) {
        *self.lock() = RemoteState::Off;
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, RemoteState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_stub_settings_are_off_for_any_folder() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(settings(dir.path()).await, RemoteSettings::OFF);
        assert_eq!(RemoteSettings::default(), RemoteSettings::OFF);
    }
}
