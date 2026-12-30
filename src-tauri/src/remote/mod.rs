//! Remote access for the phone app (`docs/design-phone.md`, sections 4.1, 9
//! and 13).
//!
//! Phone issue 0.2 gives the contract that the core calls; each part is a
//! stub that keeps the behaviour of today:
//!
//! - [`settings`]: the read of `<data dir>/remote.json` before the core is
//!   known (`state::start`). Issue 1.1 reads and checks the file
//!   (section 9.2). Until then remote access is always off.
//! - [`RemoteAccess`]: the handle that the app keeps as Tauri state from
//!   its start (`lib.rs`), as `UpdateHold` of the updater. The commands of
//!   remote access take it (`State<'_, RemoteAccess>`), so they work also
//!   when the core did not start. The core keeps a clone, so that
//!   `Core::shutdown` stops remote access first.
//! - [`RemoteService`]: it starts after the core is ready (`state::start`),
//!   and goes into the handle ([`RemoteAccess::attach`]). `Core::shutdown`
//!   and `Core::abort` stop it first, in at most [`STOP_LIMIT`] (section
//!   13.1). Issue 1.1 builds its state machine, the endpoint and the
//!   pairing; issue 2.1 builds the bridge, which adds the lanes of each
//!   phone to `Core::fanout` (rule 7 of `tests/architecture.rs` allows it).
//!   `state.rs` calls `core.notices().set_phone_notices(..)` with the hook
//!   of the bridge: rule 7 refuses `Core::notices` here.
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

/// The handle of remote access (`docs/design-phone.md`, section 5.4).
///
/// The app keeps one as Tauri state from its start (`lib.rs`); each clone
/// sees the same place. `state::start` gives a clone to the core, and puts
/// the service in after the core is ready. The commands of remote access
/// read it with no wait for the core. A stop takes the service and closes
/// the place: a service that comes later gets back an error, and the caller
/// stops it. Issue 1.1 adds the state that the page shows before the core
/// is ready (the settings of [`settings`]).
#[derive(Debug, Clone, Default)]
pub struct RemoteAccess(Arc<Mutex<Slot>>);

#[derive(Debug, Default)]
struct Slot {
    service: Option<Arc<RemoteService>>,
    closed: bool,
}

impl RemoteAccess {
    /// Keeps `service`.
    ///
    /// # Errors
    ///
    /// Gives the service back when the place is closed (the core stops).
    pub fn attach(&self, service: Arc<RemoteService>) -> Result<(), Arc<RemoteService>> {
        let mut slot = self.lock();
        if slot.closed {
            return Err(service);
        }
        slot.service = Some(service);
        Ok(())
    }

    /// The service, when it started and no stop took it.
    pub fn service(&self) -> Option<Arc<RemoteService>> {
        self.lock().service.clone()
    }

    /// Takes the service, closes the place, and stops the service in at
    /// most [`STOP_LIMIT`]. `false` when the stop did not end in time.
    pub async fn stop(&self) -> bool {
        let service = {
            let mut slot = self.lock();
            slot.closed = true;
            slot.service.take()
        };
        match service {
            Some(service) => stop_service(&service).await,
            None => true,
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Slot> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Stops `service` in at most [`STOP_LIMIT`]. `false` when the stop did not
/// end in time.
pub async fn stop_service(service: &RemoteService) -> bool {
    if tokio::time::timeout(STOP_LIMIT, service.stop())
        .await
        .is_err()
    {
        tracing::warn!("remote access did not stop in time");
        return false;
    }
    true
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
    async fn a_stop_takes_the_service_and_closes_the_place_for_each_clone() {
        let access = RemoteAccess::default();
        let clone = access.clone();
        let service = Arc::new(RemoteService {
            state: Mutex::new(RemoteState::Off),
        });
        clone.attach(Arc::clone(&service)).unwrap();
        assert!(access.service().is_some());
        assert!(access.stop().await);
        assert!(clone.service().is_none());
        assert!(clone.attach(service).is_err());
        // A second stop has nothing to stop.
        assert!(access.stop().await);
    }

    #[tokio::test]
    async fn the_stub_settings_are_off_for_any_folder() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(settings(dir.path()).await, RemoteSettings::OFF);
        assert_eq!(RemoteSettings::default(), RemoteSettings::OFF);
    }
}
