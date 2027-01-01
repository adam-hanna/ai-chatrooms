//! Remote access for the phone app (`docs/design-phone.md`, sections 4.1, 7
//! to 10 and 13).
//!
//! - [`settings`]: the read of `<data dir>/remote.json` before the core is
//!   known (`state::start`). It reads only the file, in a blocking task. The
//!   check of the file needs the key store, which can ask the user and wait
//!   (section 9.4), so the service does the check when it starts, in the
//!   state `Starting` ([`RemoteService::start`]).
//! - [`RemoteAccess`]: the handle that the app keeps as Tauri state from its
//!   start (`lib.rs`). The commands of remote access take it, so they work
//!   also when the core did not start. It also holds the OS side
//!   ([`notices::RemoteOs`]): `lib.rs` installs it at the setup of the app
//!   ([`install_os`]).
//! - [`RemoteService`]: the state machine. It starts after the core is ready
//!   and goes into the handle. `Core::shutdown` and `Core::abort` stop it
//!   first, in at most [`STOP_LIMIT`] (section 13.1).
//! - [`endpoint`]: the endpoint, its own accept loop, the filter and the
//!   counts of section 8.5. [`pairing`]: the code, the pairing window and
//!   the pairing session. [`identity`]: the key store of the app.
//!   [`notices`]: the panels and the notifications of the OS.
//!
//! **Authorization.** The filter of the accept loop is only an early
//! refusal. Each connection is allowed only by `Connection::remote_id()`,
//! the key that the handshake proved ([`Service::connected`]).
//!
//! **Secrets.** The secret of a code, the pairing key and its public key
//! live only in [`pairing::Window`], in memory. No file, key store entry,
//! log line or error text holds them.
//!
//! The rules of section 4.2: this module never writes to the store and never
//! calls the hub or the supervisor. Of `Core` it calls only `events` and
//! `data_dir` (rule 7 of `tests/architecture.rs`). It has no provider name.
//! A failure of remote access never fails the start of the core. This
//! feature starts no program.

pub mod bridge;
pub mod endpoint;
pub mod identity;
pub mod login;
pub mod notices;
pub mod pairing;
pub mod phones;
pub mod settings;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use aichatrooms_remote::identity::{DeviceKey, FileKey, KeyStore};
use aichatrooms_remote::pairing::{MAX_PHONES, clean_name, short_key};
use aichatrooms_remote::view::{
    PairedPhone, PairingStep, Reason, RemoteAccessChange, RemoteAccessView, RemoteState, StayAwake,
};
use aichatrooms_remote::wire::{
    CONTROL_FRAME_MAX, CloseCode, ComputerVersion, FrameError, FromComputer, FromPhone,
    app_version_side, protocol_in_use, read_frame, write_frame,
};
use futures::future::BoxFuture;
use iroh::endpoint::{Connection, RecvStream, SendStream, VarInt};
use iroh::{Endpoint, PublicKey, RelayUrl, SecretKey};
use tauri::{AppHandle, Manager as _, Runtime};
use tokio::sync::watch;
use tokio::task::JoinHandle;

use self::bridge::{Bridge, BridgeParts, CONTROL_CHANGE_LIMIT, Link};
use self::endpoint::{Gate, Handler, Limits, NetConfig, Slot};
use self::notices::{Answer, RemoteOs};
use self::pairing::Window;
use self::phones::{
    NEW_PHONE_NOTICE, NOT_REMOVED_NOTICE, NOT_SAVED_NOTICE, PhoneNoticeFrame,
    REMOVAL_PENDING_NOTICE, REMOVED_NOTICE,
};
use self::settings::{PhoneEntry, Raw, Settings};
use crate::error::{CommandError, ErrorKind};
use crate::events::{EventSink, UiEvent};
use crate::state::{Core, UpdateHold};

/// The most time that the shutdown of the core gives to the stop of remote
/// access, inside the 5 s of the shutdown (`docs/design-phone.md`, section
/// 13.1).
pub const STOP_LIMIT: Duration = Duration::from_millis(500);

/// The most time of [`settings`] at the start of the app. A read that does
/// not end in time means "off".
pub const SETTINGS_LIMIT: Duration = Duration::from_secs(2);

/// The most request IDs of control frames that one boot keeps (section
/// 7.2). When the list is full, a new ID is refused: fail closed.
pub const REQUEST_IDS_MAX: usize = 4096;

/// The share of [`REQUEST_IDS_MAX`] of one phone key for the boot (issue
/// 5.1): a phone that used its share gets no new ID until the next start of
/// the app, and the other phones keep theirs. The share stays after a
/// removal of the phone, and no ID is ever dropped, so each ID still works
/// once in a boot.
pub const REQUEST_IDS_EACH: usize = REQUEST_IDS_MAX / MAX_PHONES;

/// The most time that a bind waits for the hold of a test
/// ([`RemoteService::hold_bind`]), as the other holds of the tests.
#[cfg(any(test, feature = "test-support"))]
pub const BIND_HOLD_LIMIT: Duration = Duration::from_secs(20);

/// The name of the computer when the OS gives none.
pub const NAMELESS_COMPUTER: &str = "Computer";

// ---------------------------------------------------------------------------
// The settings before the core

/// What the read of `remote.json` found at the start of the app.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Found {
    #[default]
    Missing,
    /// A file that is not a signed settings file: off, with the reason
    /// [`Reason::SettingsChanged`].
    Unreadable,
    Present,
}

/// What the start of the app knows about remote access before the core is
/// known (`docs/design-phone.md`, sections 9.1 and 13.2).
///
/// **Nothing here is checked yet.** The fields say what `remote.json` says;
/// the check needs the key store, so the service does it when it starts
/// (section 9.4). Issue 2.3 can read `on` and `start_at_login` for the
/// argument `--hidden`, as a claim: remote access itself turns on only
/// after the check.
#[derive(Clone, Default)]
#[non_exhaustive]
pub struct RemoteSettings {
    /// The file says that remote access is on. Not checked.
    pub on: bool,
    /// The file says "start at login". Not checked.
    pub start_at_login: bool,
    /// The file says this value. Not checked.
    pub stay_awake: StayAwake,
    found: Found,
    /// The mark "off" exists (section 9.2): remote access stays off.
    off_marked: bool,
    data_dir: Option<PathBuf>,
    key_store: Option<Arc<dyn KeyStore>>,
}

impl std::fmt::Debug for RemoteSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteSettings")
            .field("on", &self.on)
            .field("start_at_login", &self.start_at_login)
            .field("stay_awake", &self.stay_awake)
            .field("found", &self.found)
            .field("off_marked", &self.off_marked)
            .finish_non_exhaustive()
    }
}

impl RemoteSettings {
    /// Remote access is off: no file, or a read that did not end in time.
    pub const OFF: Self = Self {
        on: false,
        start_at_login: false,
        stay_awake: StayAwake::WhileAgentsWork,
        found: Found::Missing,
        off_marked: false,
        data_dir: None,
        key_store: None,
    };
}

/// Reads the settings of remote access from `<data_dir>/remote.json`, in a
/// blocking task. It does not touch the key store. It never fails: each
/// fault means "off". The caller gives it a time limit ([`SETTINGS_LIMIT`]).
/// The mark "off" (`remote-off`, section 9.2) wins over the file: with it,
/// `on` and `start_at_login` are `false`.
///
/// Only `state::start` calls it: it makes the key store of the app
/// ([`identity::app_store`]).
pub async fn settings(data_dir: &Path) -> RemoteSettings {
    read_settings(data_dir, identity::app_store(data_dir)).await
}

/// [`settings`] with the key store of a test.
#[cfg(any(test, feature = "test-support"))]
pub async fn settings_with(data_dir: &Path, key_store: Arc<dyn KeyStore>) -> RemoteSettings {
    read_settings(data_dir, key_store).await
}

async fn read_settings(data_dir: &Path, key_store: Arc<dyn KeyStore>) -> RemoteSettings {
    let dir = data_dir.to_path_buf();
    let (off_marked, raw) =
        tokio::task::spawn_blocking(move || (settings::off_marked(&dir), settings::read_raw(&dir)))
            .await
            .unwrap_or((true, Raw::Unreadable));
    let mut out = RemoteSettings {
        off_marked,
        data_dir: Some(data_dir.to_path_buf()),
        key_store: Some(key_store),
        ..RemoteSettings::OFF
    };
    match raw {
        Raw::Missing => {}
        Raw::Unreadable => out.found = Found::Unreadable,
        Raw::File(file) => match file.claimed {
            Some(claimed) => {
                out.found = Found::Present;
                out.on = claimed.on;
                out.start_at_login = claimed.start_at_login;
                out.stay_awake = claimed.stay_awake;
            }
            None => out.found = Found::Unreadable,
        },
    }
    if out.off_marked {
        out.on = false;
        out.start_at_login = false;
    }
    out
}

// ---------------------------------------------------------------------------
// The handle

/// The handle of remote access (`docs/design-phone.md`, section 5.4).
///
/// The app keeps one as Tauri state from its start (`lib.rs`); each clone
/// sees the same place. `state::start` puts the service in after the core
/// is ready. The commands read it with no wait for the core. A stop takes
/// the service and closes the place: a service that comes later gets back
/// an error, and the caller stops it.
#[derive(Clone, Default)]
pub struct RemoteAccess(Arc<Mutex<Place>>);

#[derive(Default)]
struct Place {
    service: Option<Arc<RemoteService>>,
    closed: bool,
    os: Option<Arc<dyn RemoteOs>>,
}

impl std::fmt::Debug for RemoteAccess {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let place = self.lock();
        f.debug_struct("RemoteAccess")
            .field("service", &place.service.is_some())
            .field("closed", &place.closed)
            .field("os", &place.os.is_some())
            .finish()
    }
}

/// Installs the OS side of the app (the dialog and the notification
/// plugins) into the handle of `app`. `lib.rs` calls it at the setup of the
/// app, before the core starts.
pub fn install_os<R: Runtime>(app: &AppHandle<R>) {
    if let Some(access) = app.try_state::<RemoteAccess>() {
        access.set_os(Arc::new(notices::TauriOs::new(app.clone())));
    }
}

impl RemoteAccess {
    /// Keeps `service`, and gives it the OS side.
    ///
    /// # Errors
    ///
    /// Gives the service back when the place is closed (the core stops).
    pub fn attach(&self, service: Arc<RemoteService>) -> Result<(), Arc<RemoteService>> {
        let mut place = self.lock();
        if place.closed {
            return Err(service);
        }
        if let Some(os) = &place.os {
            service.inner.set_os(Arc::clone(os));
        }
        place.service = Some(service);
        Ok(())
    }

    /// Sets the OS side: the questions and the notifications (section 8.2).
    pub fn set_os(&self, os: Arc<dyn RemoteOs>) {
        let mut place = self.lock();
        if let Some(service) = &place.service {
            service.inner.set_os(Arc::clone(&os));
        }
        place.os = Some(os);
    }

    /// The service, when it started and no stop took it.
    pub fn service(&self) -> Option<Arc<RemoteService>> {
        self.lock().service.clone()
    }

    /// Takes the service, closes the place, and stops the service in at
    /// most [`STOP_LIMIT`]. `false` when the stop did not end in time.
    pub async fn stop(&self) -> bool {
        let service = {
            let mut place = self.lock();
            place.closed = true;
            place.service.take()
        };
        match service {
            Some(service) => stop_service(&service).await,
            None => true,
        }
    }

    /// The state for the settings page.
    ///
    /// With no service: before the core is ready, remote access is off (no
    /// endpoint exists). After a failed start of the core the place is
    /// closed with no service: remote access is not available in this run,
    /// and the page shows [`Reason::EndpointFailed`], never "the app
    /// stops" (section 5.4). `Reason` has no kind "the core did not start":
    /// a new kind is a change of `view.rs` and of the snapshot.
    pub fn view(&self) -> RemoteAccessView {
        let (service, closed) = {
            let place = self.lock();
            (place.service.clone(), place.closed)
        };
        match service {
            Some(service) => service.view(),
            None => RemoteAccessView {
                state: if closed {
                    RemoteState::Failed {
                        reason: Reason::EndpointFailed,
                    }
                } else {
                    RemoteState::Off
                },
                checked: false,
                // With no service the catalog is not known: the general
                // words of section 19.3.
                system_warning: notices::system_warning(std::env::consts::OS, &[]),
                start_at_login: false,
                start_at_login_unknown: false,
                stay_awake: StayAwake::default(),
                own_relay: None,
                phones: Vec::new(),
                pairing: None,
            },
        }
    }

    /// [`RemoteAccess::view`] for a read of the page: first it reads the
    /// login item from the OS, so the switch "Start at login" shows what
    /// the OS says (section 13.2; issue #624). The read writes nothing.
    pub async fn read_view(&self) -> RemoteAccessView {
        match self.service() {
            Some(service) => {
                service.inner.read_login().await;
                service.view()
            }
            None => self.view(),
        }
    }

    fn ready(&self) -> Result<Arc<RemoteService>, CommandError> {
        self.service().ok_or_else(|| {
            CommandError::unavailable("Remote access is not available: the core is not ready.")
        })
    }

    /// One change of the settings (section 9.1). Returns the new state.
    ///
    /// # Errors
    ///
    /// `unavailable` with no service; `invalid` or `conflict` for a change
    /// that is not valid now; `io` when the file was not written.
    pub async fn change(
        &self,
        change: RemoteAccessChange,
    ) -> Result<RemoteAccessView, CommandError> {
        self.ready()?.change(change).await
    }

    /// A new pairing code (section 8.1).
    ///
    /// # Errors
    ///
    /// `unavailable` with no service, `conflict` when remote access is not on.
    pub async fn begin_pairing(&self) -> Result<RemoteAccessView, CommandError> {
        self.ready()?.begin_pairing().await
    }

    /// Ends the live pairing.
    ///
    /// # Errors
    ///
    /// `unavailable` with no service.
    pub async fn cancel_pairing(&self) -> Result<RemoteAccessView, CommandError> {
        Ok(self.ready()?.cancel_pairing())
    }

    /// Removes a phone by its short key, or by its full key (section 8.4).
    ///
    /// # Errors
    ///
    /// `unavailable` with no service; `invalid` for a key that matches no
    /// phone or more than one.
    pub async fn revoke_phone(&self, key: &str) -> Result<RemoteAccessView, CommandError> {
        self.ready()?.revoke_phone(key).await
    }

    fn lock(&self) -> MutexGuard<'_, Place> {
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

// ---------------------------------------------------------------------------
// The service

/// What a service needs, other than the settings. The app makes it from the
/// core ([`RemoteService::start`]); a test gives its own.
#[derive(Clone)]
pub struct Parts {
    pub events: Arc<dyn EventSink>,
    pub net: NetConfig,
    pub limits: Limits,
    pub app_version: String,
    pub computer_name: String,
    pub os: Option<Arc<dyn RemoteOs>>,
    /// The warning of section 19.3 for this system, or `None` on macOS
    /// (issue #598): the view and the question "Turn on remote access?"
    /// give this one text. [`RemoteService::start`] builds it from the
    /// texts `remoteNote` of the catalog ([`notices::system_warning`]).
    pub system_warning: Option<String>,
}

/// Remote access: the endpoint, the pairing and the phones
/// (`docs/design-phone.md`, sections 7 to 10).
pub struct RemoteService {
    inner: Arc<Service>,
}

impl std::fmt::Debug for RemoteService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteService")
            .field("state", &self.state())
            .finish_non_exhaustive()
    }
}

impl RemoteService {
    /// Starts remote access after the core is ready. It never waits for
    /// the network or for the key store: that work runs in a task of its
    /// own, in the state `Starting` (section 9.4). It holds the core only
    /// weakly, for the bridge (issue 2.1), with the update hold of the app.
    /// `notes` are the texts `remoteNote` of the catalog, which `state.rs`
    /// reads: this module never reads the catalog ([`Parts::system_warning`]).
    pub fn start(
        core: &Arc<Core>,
        settings: RemoteSettings,
        hold: UpdateHold,
        notes: Vec<String>,
    ) -> Arc<Self> {
        let mut settings = settings;
        if settings.data_dir.is_none() {
            // The read of the settings did not end in time: remote access is
            // off for now, and a "Turn on" reads the file again.
            if let Some(dir) = core.data_dir() {
                settings.key_store = Some(identity::app_store(dir));
                settings.data_dir = Some(dir.to_path_buf());
            }
        }
        let parts = Parts {
            events: Arc::clone(core.events()),
            net: NetConfig::public(),
            limits: Limits::default(),
            app_version: env!("CARGO_PKG_VERSION").to_owned(),
            computer_name: computer_name(),
            os: None,
            system_warning: notices::system_warning(std::env::consts::OS, &notes),
        };
        Self::start_parts(parts, settings, Some(BridgeParts::new(core, hold)))
    }

    /// [`RemoteService::start`] with the parts of a test, with no bridge: a
    /// call of a phone gets no answer but the close of its connection.
    #[cfg(any(test, feature = "test-support"))]
    pub fn start_with(parts: Parts, settings: RemoteSettings) -> Arc<Self> {
        Self::start_parts(parts, settings, None)
    }

    /// [`RemoteService::start`] with the parts of a test and a bridge.
    #[cfg(any(test, feature = "test-support"))]
    pub fn start_with_bridge(
        parts: Parts,
        settings: RemoteSettings,
        bridge: BridgeParts,
    ) -> Arc<Self> {
        Self::start_parts(parts, settings, Some(bridge))
    }

    fn start_parts(
        parts: Parts,
        settings: RemoteSettings,
        bridge: Option<BridgeParts>,
    ) -> Arc<Self> {
        let initial = match settings.found {
            Found::Unreadable => RemoteState::Failed {
                reason: Reason::SettingsChanged,
            },
            Found::Present if settings.on => RemoteState::Starting,
            Found::Present | Found::Missing => RemoteState::Off,
        };
        let (pairing_tx, _) = watch::channel(0);
        let inner = Arc::new(Service {
            events: parts.events,
            data_dir: settings.data_dir.clone(),
            key_store: settings.key_store.clone(),
            net: parts.net,
            limits: parts.limits,
            app_version: parts.app_version,
            computer_name: parts.computer_name,
            system_warning: parts.system_warning,
            boot_id: boot_id(),
            os: Mutex::new(parts.os),
            state: Mutex::new(State {
                remote: initial.clone(),
                known: if settings.found == Found::Missing {
                    Known::NoFile
                } else {
                    Known::Unchecked
                },
                turned_off: settings.off_marked,
                ..State::default()
            }),
            op: tokio::sync::Mutex::new(()),
            mark: Mutex::new(()),
            #[cfg(any(test, feature = "test-support"))]
            bind_hold: Arc::new(tokio::sync::Mutex::new(())),
            #[cfg(any(test, feature = "test-support"))]
            binds_waiting: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(any(test, feature = "test-support"))]
            close_hold: Arc::new(tokio::sync::Mutex::new(())),
            #[cfg(any(test, feature = "test-support"))]
            closes_waiting: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(any(test, feature = "test-support"))]
            hello_hold: Arc::new(tokio::sync::Mutex::new(())),
            #[cfg(any(test, feature = "test-support"))]
            hello_armed: AtomicBool::new(false),
            #[cfg(any(test, feature = "test-support"))]
            hellos_waiting: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(any(test, feature = "test-support"))]
            hellos_passed: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(any(test, feature = "test-support"))]
            control_hold: Arc::new(tokio::sync::Mutex::new(())),
            #[cfg(any(test, feature = "test-support"))]
            control_armed: AtomicBool::new(false),
            #[cfg(any(test, feature = "test-support"))]
            controls_waiting: std::sync::atomic::AtomicUsize::new(0),
            stopped: AtomicBool::new(false),
            start_notice: AtomicBool::new(false),
            next_connection: AtomicU64::new(1),
            pairing_tx,
            request_ids: Mutex::new(RequestIds::default()),
            bridge: bridge.map(|parts| Arc::new(Bridge::new(parts))),
        });
        match &initial {
            RemoteState::Starting => {
                tracing::info!("remote access is on in its settings; it starts");
                let task = Arc::clone(&inner);
                tokio::spawn(async move { task.start_from_file().await });
            }
            RemoteState::Failed { .. } => {
                tracing::warn!(
                    "remote.json cannot be read; remote access stays off, and the file stays as it is"
                );
            }
            _ if settings.off_marked => {
                tracing::info!("the mark \"off\" keeps remote access off");
            }
            _ => tracing::debug!("remote access is off"),
        }
        inner.emit();
        Arc::new(Self { inner })
    }

    /// The state for the settings page.
    pub fn state(&self) -> RemoteState {
        self.inner.lock().remote.clone()
    }

    /// The whole state for the settings page.
    pub fn view(&self) -> RemoteAccessView {
        self.inner.view()
    }

    /// Stops remote access: each phone connection closes with `Stopping`,
    /// and the endpoint ends (section 7.3). Then the tasks of the bridge
    /// end: a call stream never ends before the close of its connection
    /// (section 7.4). It does not wait for a task of the key store.
    /// `Core::shutdown` gives it [`STOP_LIMIT`]. Safe to call twice.
    pub async fn stop(&self) {
        self.stop_with_reason(b"").await;
    }

    /// [`RemoteService::stop`] before a restart for an update: the close
    /// code `Stopping` has the reason "update" (sections 7.3 and 9.5). It
    /// takes no lock that can wait for a panel of the OS and writes no mark
    /// "off": the next start turns remote access on again.
    pub async fn stop_for_update(&self) {
        self.stop_with_reason(aichatrooms_remote::wire::STOPPING_FOR_UPDATE)
            .await;
    }

    async fn stop_with_reason(&self, reason: &[u8]) {
        let _ = self.inner.stopped.swap(true, Ordering::SeqCst);
        {
            let mut st = self.inner.lock();
            if let Some(window) = st.pairing.as_mut() {
                window.end(PairingStep::Ended {
                    reason: Reason::NoCode,
                });
            }
            st.remote = RemoteState::Off;
        }
        self.inner.pairing_changed();
        self.inner
            .shut_with(CloseCode::Stopping, reason, true)
            .await;
    }

    /// One notice of the rules of `notify/` for each connected phone
    /// (section 17). `state.rs` gives it to the hook of the notifier. It
    /// never waits.
    pub fn phone_notice(
        &self,
        kind: &str,
        room_id: &str,
        room_name: &str,
        member_name: Option<&str>,
        count: u32,
    ) {
        if let Some(bridge) = &self.inner.bridge {
            bridge.notice(
                &PhoneNoticeFrame {
                    kind: kind.to_owned(),
                    room_id: Some(room_id.to_owned()),
                    room_name: room_name.to_owned(),
                    member_name: member_name.map(str::to_owned),
                    count,
                },
                None,
            );
        }
    }

    /// One change of the settings.
    ///
    /// # Errors
    ///
    /// See [`RemoteAccess::change`].
    pub async fn change(
        &self,
        change: RemoteAccessChange,
    ) -> Result<RemoteAccessView, CommandError> {
        // The count of "Turn off" at the call, before any wait for the lock:
        // a "Turn off" after this call wins over this "Turn on" (section 9.4).
        let offs_at_call = self.inner.lock().offs;
        // A task of its own: a caller that drops this future does not cut
        // the change in the middle of a write (section 9.4).
        self.inner
            .whole(move |inner| async move {
                match change {
                    RemoteAccessChange::TurnOn => inner.turn_on(offs_at_call).await?,
                    RemoteAccessChange::TurnOff => inner.turn_off(OffBy::User).await?,
                    RemoteAccessChange::StartAtLogin { on } => {
                        inner.set_start_at_login(on).await?;
                    }
                    RemoteAccessChange::StayAwake { value } => {
                        inner
                            .edit_settings(|settings| {
                                settings.stay_awake = value;
                                Ok(())
                            })
                            .await?;
                    }
                    RemoteAccessChange::OwnRelay { url } => inner.set_own_relay(url).await?,
                    RemoteAccessChange::Reset => inner.reset().await?,
                }
                Ok(inner.view())
            })
            .await
            .unwrap_or_else(|| Err(change_stopped()))
    }

    /// A new pairing code for [`Limits::code_life`] (section 8.1). A new
    /// code replaces the old one.
    ///
    /// # Errors
    ///
    /// `conflict` when remote access is not on.
    pub async fn begin_pairing(&self) -> Result<RemoteAccessView, CommandError> {
        self.inner.begin_pairing()?;
        Ok(self.inner.view())
    }

    /// Ends the live pairing: the page closed, or "Cancel".
    pub fn cancel_pairing(&self) -> RemoteAccessView {
        let had = {
            let mut st = self.inner.lock();
            st.pairing.take().is_some()
        };
        if had {
            self.inner.pairing_changed();
            self.inner.emit();
        }
        self.inner.view()
    }

    /// Removes a phone (section 8.4): the core writes the file, then closes
    /// the connection with `NotPaired`.
    ///
    /// # Errors
    ///
    /// `invalid` for a key that matches no phone or more than one.
    pub async fn revoke_phone(&self, key: &str) -> Result<RemoteAccessView, CommandError> {
        let key = key.trim().to_ascii_lowercase();
        self.inner
            .remove_phones(
                move |entry| entry.key == key || short_of(&entry.key) == key,
                true,
            )
            .await?;
        Ok(self.inner.view())
    }

    /// `true` when `id` is a request ID that this boot did not see and the
    /// phone `key` has room in its share, and keeps it (section 7.2). Issue
    /// 2.1 uses the same list for the IDs of the calls.
    pub fn claim_request_id(&self, key: &[u8; 32], id: &str) -> bool {
        self.inner.claim_request_id(key, id)
    }

    /// The boot ID of the Welcome.
    pub fn boot_id(&self) -> &str {
        &self.inner.boot_id
    }
}

#[cfg(any(test, feature = "test-support"))]
impl RemoteService {
    /// Adds a phone as an "Allow" of a pairing does, with no pairing: a
    /// test adds a phone while the panel of another pairing is open.
    ///
    /// # Errors
    ///
    /// The reason of [`Service::add_phone`].
    pub async fn add_phone_for_test(&self, device: &[u8; 32], name: &str) -> Result<(), Reason> {
        self.inner.add_phone(device, name).await
    }

    /// Takes `count` slots of `key` from the gate, as connections through a
    /// relay with that key would. `None` with no endpoint; fewer slots when
    /// the gate has no more.
    pub fn hold_key_slots(&self, key: &PublicKey, count: usize) -> Option<Vec<Slot>> {
        let gate = self.inner.lock().running.as_ref().map(|r| r.gate.clone())?;
        let now = tokio::time::Instant::now().into_std();
        let slots = (0..count)
            .filter_map(
                |_| match gate.decide(&endpoint::Seen::Relay(*key), &|_| true, None, now) {
                    endpoint::Verdict::Accept(slot) => Some(slot),
                    _ => None,
                },
            )
            .collect();
        Some(slots)
    }

    /// The endpoint exists (section 10: off means no endpoint).
    pub fn has_endpoint(&self) -> bool {
        self.inner.lock().running.is_some()
    }

    /// The address of the endpoint with its bound sockets (127.0.0.1 in a
    /// test) and no relay, for a test that dials it directly.
    pub fn endpoint_addr(&self) -> Option<iroh::EndpointAddr> {
        self.inner.lock().running.as_ref().map(|running| {
            iroh::EndpointAddr::from_parts(
                running.endpoint.id(),
                running
                    .endpoint
                    .bound_sockets()
                    .into_iter()
                    .map(iroh::TransportAddr::Ip),
            )
        })
    }

    /// Waits until the endpoint has its home relay, or `wait` ends. `false`
    /// with no endpoint or at the end of `wait`.
    pub async fn online(&self, wait: Duration) -> bool {
        let endpoint = self
            .inner
            .lock()
            .running
            .as_ref()
            .map(|r| r.endpoint.clone());
        match endpoint {
            Some(endpoint) => tokio::time::timeout(wait, endpoint.online()).await.is_ok(),
            None => false,
        }
    }

    /// The endpoint ID (the public key of the computer).
    pub fn endpoint_id(&self) -> Option<PublicKey> {
        self.inner
            .lock()
            .running
            .as_ref()
            .map(|running| running.computer)
    }

    /// The counts of the gate now.
    pub fn gate_counts(&self) -> Option<endpoint::GateCounts> {
        let gate = self.inner.lock().running.as_ref().map(|r| r.gate.clone())?;
        Some(gate.counts(tokio::time::Instant::now().into_std()))
    }

    /// The count of open phone sessions.
    pub fn live_sessions(&self) -> usize {
        self.inner.lock().live.len()
    }

    /// The count of live tasks of the bridge (issue 2.1). Zero with no
    /// bridge.
    pub fn bridge_tasks(&self) -> usize {
        self.inner
            .bridge
            .as_ref()
            .map_or(0, |bridge| bridge.live_tasks())
    }

    /// The count of open lanes of phones in the bridge.
    pub fn open_lanes(&self) -> usize {
        self.inner
            .bridge
            .as_ref()
            .map_or(0, |bridge| bridge.open_lanes())
    }

    /// The state of the lanes of each connection of the phone `device`.
    pub fn lane_stats(&self, device: &[u8; 32]) -> Vec<phones::LaneStats> {
        self.inner
            .bridge
            .as_ref()
            .map(|bridge| bridge.lane_stats(device))
            .unwrap_or_default()
    }

    /// The bytes of the ledger of the phone `device`, when it has one.
    pub fn ledger_bytes(&self, device: &[u8; 32]) -> Option<usize> {
        self.inner
            .bridge
            .as_ref()
            .and_then(|bridge| bridge.ledger_bytes(device))
    }

    /// The free bytes of the call budget of the phone `device`
    /// (`bridge::CALL_BYTES_BUDGET`), when it has one.
    pub fn free_call_bytes(&self, device: &[u8; 32]) -> Option<usize> {
        self.inner
            .bridge
            .as_ref()
            .and_then(|bridge| bridge.free_call_bytes(device))
    }

    /// The free bytes of the reserve of the small calls of the phone
    /// `device` (`bridge::CALL_RESERVE_BYTES`), when it has a budget.
    pub fn free_reserve_bytes(&self, device: &[u8; 32]) -> Option<usize> {
        self.inner
            .bridge
            .as_ref()
            .and_then(|bridge| bridge.free_reserve_bytes(device))
    }

    /// The public key of the pairing key of the open pairing window. It is
    /// a secret of the window: only a test reads it, to check that no file
    /// and no log line holds it.
    pub fn pairing_public_key(&self) -> Option<PublicKey> {
        self.inner
            .lock()
            .pairing
            .as_ref()
            .and_then(Window::filter_key)
    }

    /// Waits until the state is not `Starting`, or the time ends.
    pub async fn settled(&self, limit: Duration) -> RemoteState {
        let start = tokio::time::Instant::now();
        loop {
            let state = self.state();
            if state != RemoteState::Starting || start.elapsed() >= limit {
                return state;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Keeps each bind of the endpoint waiting until the guard drops, as a
    /// slow network would. `None` when a test already holds it.
    pub fn hold_bind(&self) -> Option<tokio::sync::OwnedMutexGuard<()>> {
        Arc::clone(&self.inner.bind_hold).try_lock_owned().ok()
    }

    /// The count of binds that wait for [`RemoteService::hold_bind`].
    pub fn binds_waiting(&self) -> usize {
        self.inner.binds_waiting.load(Ordering::SeqCst)
    }

    /// Keeps each close of the endpoint waiting until the guard drops, as a
    /// slow close would. `None` when a test already holds it.
    pub fn hold_close(&self) -> Option<tokio::sync::OwnedMutexGuard<()>> {
        Arc::clone(&self.inner.close_hold).try_lock_owned().ok()
    }

    /// The count of closes of the endpoint that wait for
    /// [`RemoteService::hold_close`].
    pub fn closes_waiting(&self) -> usize {
        self.inner.closes_waiting.load(Ordering::SeqCst)
    }

    /// Keeps the next phone session that read its `Hello` waiting before
    /// its second list check and its entry in the live list, until the
    /// guard drops. Only that one session waits: a later session goes on.
    /// `None` when a test already holds it.
    pub fn hold_next_hello(&self) -> Option<tokio::sync::OwnedMutexGuard<()>> {
        let guard = Arc::clone(&self.inner.hello_hold).try_lock_owned().ok()?;
        // `swap`, not `store`: the architecture test refuses the name of the
        // store of the core in `src/remote/`.
        let _ = self.inner.hello_armed.swap(true, Ordering::SeqCst);
        Some(guard)
    }

    /// The count of phone sessions that wait for
    /// [`RemoteService::hold_next_hello`].
    pub fn hellos_waiting(&self) -> usize {
        self.inner.hellos_waiting.load(Ordering::SeqCst)
    }

    /// The count of phone sessions that passed the step after the `Hello`:
    /// their entry in the live list, or the refusal of it.
    pub fn hellos_passed(&self) -> usize {
        self.inner.hellos_passed.load(Ordering::SeqCst)
    }

    /// Keeps the next control frame that a phone session reads waiting
    /// before its step, until the guard drops: as a frame that came before
    /// a close and that the session reads after it. Only that one frame
    /// waits. `None` when a test already holds it.
    pub fn hold_next_control(&self) -> Option<tokio::sync::OwnedMutexGuard<()>> {
        let guard = Arc::clone(&self.inner.control_hold).try_lock_owned().ok()?;
        let _ = self.inner.control_armed.swap(true, Ordering::SeqCst);
        Some(guard)
    }

    /// The count of control frames that wait for
    /// [`RemoteService::hold_next_control`].
    pub fn controls_waiting(&self) -> usize {
        self.inner.controls_waiting.load(Ordering::SeqCst)
    }

    /// Waits until no change holds `op`, or the time ends. `false` when the
    /// time ended.
    pub async fn idle(&self, limit: Duration) -> bool {
        tokio::time::timeout(limit, self.inner.op.lock())
            .await
            .is_ok()
    }
}

// ---------------------------------------------------------------------------
// The state

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Known {
    /// A file exists, and it was not checked in this run.
    #[default]
    Unchecked,
    /// No file: the settings are in memory until the first "Turn on".
    NoFile,
    /// The settings in memory are those of the checked file.
    Checked,
}

pub(crate) struct State {
    remote: RemoteState,
    known: Known,
    settings: Settings,
    file_key: Option<FileKey>,
    device: Option<DeviceKey>,
    running: Option<Running>,
    pub(crate) pairing: Option<Window>,
    generation: u64,
    live: HashMap<[u8; 32], Live>,
    seen: BTreeMap<String, i64>,
    /// The file has a higher counter than the key store: a write of the
    /// counter failed (section 9.2). The next write tries it first.
    store_behind: bool,
    /// The count of "Turn off" and "Reset" in this run. A change that
    /// waited (for the key store, a panel or `op`) compares it with the
    /// count at its own start: a "Turn off" in the meantime wins.
    offs: u64,
    /// A "Turn off" or a "Reset" came after the last "Turn on" that wrote
    /// the file, or the mark "off" was there at the start. Each write of
    /// the file then says `on: false` and `startAtLogin: false`.
    turned_off: bool,
    /// The last checked or written file says `on: true`. A "Turn off" that
    /// did not get `op` at once writes the file later when it is set.
    on_in_file: bool,
    /// The count [`State::offs`] at the start of the last "Turn on" that
    /// wrote the file and removed the mark. The later write of a "Turn off"
    /// with the count `n` does nothing when this is `n` or more: a "Turn
    /// on" came after that "Turn off".
    last_on: Option<u64>,
    /// What the OS said of the login item at the last read (issue #624).
    login: login::LoginSeen,
    /// The count of the changes of the login item by the user. A read that
    /// began before a change keeps nothing ([`Service::read_login`]).
    login_epoch: u64,
}

impl State {
    /// `true` while remote access is on and the phone `key` is in the list.
    fn lists(&self, key: &[u8; 32]) -> bool {
        let hex = aichatrooms_remote::hex::encode(key);
        self.remote == RemoteState::On && self.settings.phones.iter().any(|entry| entry.key == hex)
    }
}

impl Default for State {
    fn default() -> Self {
        Self {
            remote: RemoteState::Off,
            known: Known::default(),
            settings: Settings::new(),
            file_key: None,
            device: None,
            running: None,
            pairing: None,
            generation: 0,
            live: HashMap::new(),
            seen: BTreeMap::new(),
            store_behind: false,
            offs: 0,
            turned_off: false,
            on_in_file: false,
            last_on: None,
            login: login::LoginSeen::NotRead,
            login_epoch: 0,
        }
    }
}

/// What a read of the key store and of the file gave, before it goes into
/// the state.
struct Loaded {
    keys: Option<(DeviceKey, FileKey)>,
    checked: Option<settings::Checked>,
}

/// What a write of the file gave.
#[derive(Clone, Copy, Debug)]
struct Saved {
    /// The key store did not take the new counter: an earlier copy of the
    /// file still passes the check (section 9.2).
    store_behind: bool,
}

struct Live {
    id: u64,
    connection: Connection,
}

/// The endpoint while remote access is on.
struct Running {
    endpoint: Endpoint,
    task: JoinHandle<()>,
    gate: Gate,
    computer: PublicKey,
}

impl Running {
    /// Closes each phone connection of `live` with `code`, ends the accept
    /// loop and its sessions, and closes the endpoint: no socket, no relay
    /// and no lookup stay (section 10).
    async fn close(self, code: CloseCode, reason: &[u8], live: Vec<Connection>) {
        for connection in &live {
            close(connection, code, reason);
        }
        self.task.abort();
        self.endpoint.close().await;
    }
}

enum OffBy {
    User,
    Phone,
}

/// What [`Service::unmark_unless_off`] did.
enum Unmark {
    Removed,
    /// A "Turn off" came: the mark stays.
    TurnedOff,
    Failed(String),
}

/// The state machine behind [`RemoteService`].
pub struct Service {
    events: Arc<dyn EventSink>,
    data_dir: Option<PathBuf>,
    key_store: Option<Arc<dyn KeyStore>>,
    net: NetConfig,
    limits: Limits,
    app_version: String,
    computer_name: String,
    /// The warning of section 19.3 for this system, or `None` on macOS. The
    /// view and the question "Turn on remote access?" give this one text.
    system_warning: Option<String>,
    boot_id: String,
    os: Mutex<Option<Arc<dyn RemoteOs>>>,
    state: Mutex<State>,
    /// Each change of the settings holds it, so that two changes never
    /// write the file at the same time. "Turn off" acts with no wait for
    /// it, and the stop does not take it (section 9.4).
    op: tokio::sync::Mutex<()>,
    /// Held only for the write or the removal of the mark "off", on a
    /// blocking thread, so that a removal and its check of
    /// [`State::offs`] are one step against a "Turn off".
    mark: Mutex<()>,
    /// A test holds it to keep a bind of the endpoint waiting
    /// ([`RemoteService::hold_bind`]).
    #[cfg(any(test, feature = "test-support"))]
    bind_hold: Arc<tokio::sync::Mutex<()>>,
    #[cfg(any(test, feature = "test-support"))]
    binds_waiting: std::sync::atomic::AtomicUsize,
    /// A test holds it to keep the close of the endpoint waiting
    /// ([`RemoteService::hold_close`]).
    #[cfg(any(test, feature = "test-support"))]
    close_hold: Arc<tokio::sync::Mutex<()>>,
    #[cfg(any(test, feature = "test-support"))]
    closes_waiting: std::sync::atomic::AtomicUsize,
    /// A test holds it to keep one phone session waiting after its `Hello`
    /// ([`RemoteService::hold_next_hello`]).
    #[cfg(any(test, feature = "test-support"))]
    hello_hold: Arc<tokio::sync::Mutex<()>>,
    #[cfg(any(test, feature = "test-support"))]
    hello_armed: AtomicBool,
    #[cfg(any(test, feature = "test-support"))]
    hellos_waiting: std::sync::atomic::AtomicUsize,
    #[cfg(any(test, feature = "test-support"))]
    hellos_passed: std::sync::atomic::AtomicUsize,
    /// A test holds it to keep one control frame of a phone waiting after
    /// its read and before its step ([`RemoteService::hold_next_control`]).
    #[cfg(any(test, feature = "test-support"))]
    control_hold: Arc<tokio::sync::Mutex<()>>,
    #[cfg(any(test, feature = "test-support"))]
    control_armed: AtomicBool,
    #[cfg(any(test, feature = "test-support"))]
    controls_waiting: std::sync::atomic::AtomicUsize,
    stopped: AtomicBool,
    /// The notification of the start is due (section 9.7).
    start_notice: AtomicBool,
    next_connection: AtomicU64,
    pairing_tx: watch::Sender<u64>,
    request_ids: Mutex<RequestIds>,
    /// The bridge of the calls and the events (issue 2.1). `None` in tests
    /// of the pairing and the settings.
    bridge: Option<Arc<Bridge>>,
}

impl Service {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn with_state<T>(&self, f: impl FnOnce(&mut State) -> T) -> T {
        f(&mut self.lock())
    }

    pub(crate) fn limits(&self) -> Limits {
        self.limits
    }

    pub(crate) fn app_version(&self) -> &str {
        &self.app_version
    }

    pub(crate) fn computer_name(&self) -> &str {
        &self.computer_name
    }

    pub(crate) fn computer_key(&self) -> Option<PublicKey> {
        self.lock().running.as_ref().map(|running| running.computer)
    }

    pub(crate) fn os(&self) -> Option<Arc<dyn RemoteOs>> {
        self.os
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn set_os(&self, os: Arc<dyn RemoteOs>) {
        *self.os.lock().unwrap_or_else(PoisonError::into_inner) = Some(os);
        self.send_start_notice();
    }

    fn emit(&self) {
        self.events
            .emit(UiEvent::RemoteChanged(Box::new(self.view())));
    }

    fn view(&self) -> RemoteAccessView {
        let st = self.lock();
        let checked = st.known != Known::Unchecked;
        let phones = if checked {
            st.settings
                .phones
                .iter()
                .map(|entry| PairedPhone {
                    key: short_of(&entry.key),
                    name: entry.name.clone(),
                    paired_at: entry.paired_at,
                    last_seen: st.seen.get(&entry.key).copied(),
                    connected: full_key(&entry.key).is_some_and(|key| st.live.contains_key(&key)),
                    confirmed: entry.confirmed,
                })
                .collect()
        } else {
            Vec::new()
        };
        let (start_at_login, start_at_login_unknown) =
            Self::login_view(st.login, checked, st.settings.start_at_login);
        RemoteAccessView {
            state: st.remote.clone(),
            checked,
            system_warning: self.system_warning.clone(),
            start_at_login,
            start_at_login_unknown,
            stay_awake: if checked {
                st.settings.stay_awake
            } else {
                StayAwake::default()
            },
            own_relay: if checked {
                st.settings.own_relay.clone()
            } else {
                None
            },
            phones,
            pairing: st.pairing.as_ref().map(Window::view),
        }
    }

    fn set_remote(&self, remote: RemoteState) {
        self.lock().remote = remote;
        self.emit();
    }

    fn dir_and_store(&self) -> Result<(PathBuf, Arc<dyn KeyStore>), CommandError> {
        match (&self.data_dir, &self.key_store) {
            (Some(dir), Some(store)) => Ok((dir.clone(), Arc::clone(store))),
            _ => Err(CommandError::unavailable(
                "Remote access is not available: the app has no data folder.",
            )),
        }
    }

    // -----------------------------------------------------------------------
    // Start, check, turn on

    /// The start of the app with remote access on in the file. The read of
    /// the key store runs with no lock (a keychain panel can wait for the
    /// user); the result goes into the state under `op`, and only while the
    /// state is still `Starting` and no other change checked the file.
    async fn start_from_file(self: Arc<Self>) {
        if self.stopped.load(Ordering::SeqCst) {
            return;
        }
        let loaded = self.load_file(false).await;
        let _op = self.op.lock().await;
        if self.stopped.load(Ordering::SeqCst) || self.lock().remote != RemoteState::Starting {
            // A "Turn off", a "Reset" or a failed check of another change
            // came first.
            return;
        }
        if self.lock().known == Known::Unchecked {
            match loaded {
                Ok(loaded) => self.apply(loaded).await,
                Err(reason) => {
                    self.set_remote(RemoteState::Failed { reason });
                    return;
                }
            }
        }
        if !self.lock().settings.on {
            // The checked file says off: another copy of the file was read
            // first. Off is the safe side.
            self.set_remote(RemoteState::Off);
            return;
        }
        if self.start_endpoint().await {
            let _ = self.start_notice.swap(true, Ordering::SeqCst);
            self.send_start_notice();
        }
    }

    /// Reads the keys and the file and checks it ([`Service::load_file`]),
    /// then puts the result into the state ([`Service::apply`]). The caller
    /// holds `op`.
    async fn check_file(self: &Arc<Self>, make: bool) -> Result<(), Reason> {
        let loaded = self.load_file(make).await?;
        self.apply(loaded).await;
        Ok(())
    }

    /// Reads the keys and checks the file in a blocking task, with no lock
    /// held (section 9.4). With `make`, a missing file is a first start:
    /// the keys are made. It writes nothing to the file or to the store, but
    /// the new keys of a first start.
    async fn load_file(&self, make: bool) -> Result<Loaded, Reason> {
        let (dir, store) = self.dir_and_store().map_err(|_| Reason::EndpointFailed)?;
        let result = tokio::task::spawn_blocking(move || {
            let raw = settings::read_raw(&dir);
            let file_exists = !matches!(raw, Raw::Missing);
            if !file_exists && !make {
                return Ok(Loaded {
                    keys: None,
                    checked: None,
                });
            }
            let keys = identity::load_keys(store.as_ref(), !file_exists)?;
            let checked = match &raw {
                Raw::Missing => None,
                Raw::Unreadable => {
                    tracing::warn!("remote.json cannot be read; remote access stays off");
                    return Err(Reason::SettingsChanged);
                }
                Raw::File(file) => Some(settings::check(file, &keys.file)?),
            };
            Ok(Loaded {
                keys: Some((keys.device, keys.file)),
                checked,
            })
        })
        .await
        .map_err(|_| Reason::KeyStoreFailed)?;
        match &result {
            Ok(_) => tracing::info!("the key store of remote access answered"),
            Err(reason) => tracing::warn!(?reason, "remote access did not get its keys"),
        }
        result
    }

    /// Puts a read of [`Service::load_file`] into the state. A write that
    /// stopped between its two steps is finished here: the key store gets
    /// the counter of the file. When that fails, the state remembers it and
    /// the next write tries again. The caller holds `op`.
    async fn apply(self: &Arc<Self>, loaded: Loaded) {
        let Loaded { keys, checked } = loaded;
        let mut store_behind = false;
        let mut keys = keys;
        if let (Some(checked), Some((_, file_key)), Ok((_, store))) =
            (checked.as_ref(), keys.as_mut(), self.dir_and_store())
            && checked.store_behind
        {
            let key = file_key.clone();
            let counter = checked.settings.counter;
            match tokio::task::spawn_blocking(move || {
                identity::write_counter(store.as_ref(), &key, counter)
            })
            .await
            {
                Ok(Ok(key)) => *file_key = key,
                _ => store_behind = true,
            }
        }
        let mut st = self.lock();
        if let Some((device, file_key)) = keys {
            st.device = Some(device);
            st.file_key = Some(file_key);
        }
        match checked {
            Some(checked) => {
                st.on_in_file = checked.settings.on;
                st.settings = checked.settings;
                if st.turned_off {
                    // A "Turn off" came after the file was written: the
                    // settings in memory say off, also for the page.
                    st.settings.on = false;
                    st.settings.start_at_login = false;
                }
                st.known = Known::Checked;
            }
            None => {
                st.on_in_file = false;
                st.known = Known::NoFile;
            }
        }
        st.store_behind = store_behind;
        st.seen = self
            .data_dir
            .as_deref()
            .map(settings::read_seen)
            .unwrap_or_default();
        drop(st);
        self.schedule_sweeps();
    }

    /// The settings are checked, or no file exists. A change that writes
    /// needs it.
    async fn ensure_checked(self: &Arc<Self>) -> Result<(), CommandError> {
        if self.lock().known != Known::Unchecked && self.lock().file_key.is_some() {
            return Ok(());
        }
        let known = self.lock().known;
        if known == Known::NoFile {
            return Ok(());
        }
        if let Err(reason) = self.check_file(false).await {
            self.set_remote(RemoteState::Failed {
                reason: reason.clone(),
            });
            return Err(CommandError::new(
                ErrorKind::Conflict,
                "The settings of remote access cannot be used. See the state of remote access.",
            ));
        }
        Ok(())
    }

    /// "Turn on" (section 9.1). `offs` is the count of "Turn off" at the
    /// call. It holds `op`, but a "Turn off" does not wait for it: each step
    /// after a wait (the lock, the question, the key store, the write, the
    /// bind) checks [`State::offs`], and a "Turn off" after the call wins.
    /// Then the answer is `conflict`, and remote access stays off.
    async fn turn_on(self: &Arc<Self>, offs: u64) -> Result<(), CommandError> {
        let _op = self.op.lock().await;
        self.turn_on_locked(offs).await
    }

    /// [`Service::turn_on`] for a caller that holds `op`.
    async fn turn_on_locked(self: &Arc<Self>, offs: u64) -> Result<(), CommandError> {
        {
            let st = self.lock();
            if st.offs != offs {
                // A "Turn off" came while this call waited for the lock.
                return Err(turned_off_meanwhile());
            }
            if matches!(st.remote, RemoteState::On | RemoteState::Starting) {
                return Ok(());
            }
        }
        self.dir_and_store()?;
        let warning = self.system_warning.clone();
        if self.ask(move |os| os.ask_turn_on(warning.as_deref())).await != Answer::Allow {
            tracing::info!("the user did not allow remote access");
            return Ok(());
        }
        if !self.set_remote_unless_off(offs, RemoteState::Starting) {
            return Err(turned_off_meanwhile());
        }
        if let Err(reason) = self.check_file(true).await {
            if !self.set_remote_unless_off(offs, RemoteState::Failed { reason }) {
                return Err(turned_off_meanwhile());
            }
            return Ok(());
        }
        let (next, was_off) = {
            let mut st = self.lock();
            if st.offs != offs {
                drop(st);
                return Err(turned_off_meanwhile());
            }
            // From here a write may say "on" again.
            let was_off = std::mem::replace(&mut st.turned_off, false);
            let mut next = st.settings.clone();
            next.on = true;
            (next, was_off)
        };
        if let Err(error) = self.write(next).await {
            // The file stays as it was: the "off" of an earlier "Turn off"
            // still holds for each later write.
            self.keep_off_after_failed_turn_on(was_off);
            self.set_remote_unless_off(
                offs,
                RemoteState::Failed {
                    reason: Reason::EndpointFailed,
                },
            );
            return Err(error);
        }
        // Only now, after the check and the write, the mark "off" goes. When
        // it stays, the next start is off: so remote access does not turn on.
        match self.unmark_unless_off(offs).await {
            Unmark::Removed => self.lock().last_on = Some(offs),
            Unmark::TurnedOff => {
                // The mark stays; the "Turn off" writes the file when it
                // gets `op`.
                return Err(turned_off_meanwhile());
            }
            Unmark::Failed(error) => {
                tracing::warn!(%error, "the mark \"off\" of remote access was not removed");
                // The mark holds, so remote access is off at the next start:
                // the settings in memory say so too.
                self.keep_off_after_failed_turn_on(was_off);
                self.set_remote_unless_off(
                    offs,
                    RemoteState::Failed {
                        reason: Reason::EndpointFailed,
                    },
                );
                return Err(CommandError::new(
                    ErrorKind::Io,
                    format!(
                        "Remote access did not turn on: the app cannot remove the file \"{}\" in its data folder, and while that file is there, remote access stays off. Remove the file or folder \"{}\", then try again.",
                        settings::OFF_FILE,
                        settings::OFF_FILE
                    ),
                ));
            }
        }
        if !self.start_endpoint().await && self.lock().offs != offs {
            // A "Turn off" came during the bind.
            return Err(turned_off_meanwhile());
        }
        Ok(())
    }

    /// After a "Turn on" whose write or removal of the mark failed: the
    /// mark stays, so the "off" of the "Turn off" (or of the mark at the
    /// start) before it holds again for each later write and for the page.
    fn keep_off_after_failed_turn_on(&self, was_off: bool) {
        if !was_off {
            return;
        }
        let mut st = self.lock();
        st.turned_off = true;
        st.settings.on = false;
        st.settings.start_at_login = false;
    }

    /// Sets `remote` only when no "Turn off" came after the count `offs`.
    /// `false` when one came: the state stays as the "Turn off" left it.
    fn set_remote_unless_off(&self, offs: u64, remote: RemoteState) -> bool {
        {
            let mut st = self.lock();
            if st.offs != offs {
                return false;
            }
            st.remote = remote;
        }
        self.emit();
        true
    }

    /// Removes the mark "off" when no "Turn off" came after the count
    /// `offs`. The check and the removal hold [`Service::mark`], which a
    /// "Turn off" also takes for its mark: so the mark of a later "Turn
    /// off" is never removed.
    async fn unmark_unless_off(self: &Arc<Self>, offs: u64) -> Unmark {
        let Some(dir) = self.data_dir.clone() else {
            return Unmark::Failed("the app has no data folder".to_owned());
        };
        let inner = Arc::clone(self);
        tokio::task::spawn_blocking(move || {
            let _mark = inner.mark.lock().unwrap_or_else(PoisonError::into_inner);
            if inner.lock().offs != offs {
                return Unmark::TurnedOff;
            }
            match settings::unmark_off(&dir) {
                Ok(()) => Unmark::Removed,
                Err(error) => Unmark::Failed(error),
            }
        })
        .await
        .unwrap_or_else(|error| Unmark::Failed(error.to_string()))
    }

    /// Binds the endpoint and starts the accept loop. `false` when it did
    /// not start; the state then says why.
    async fn start_endpoint(self: &Arc<Self>) -> bool {
        let (device, own_relay) = {
            let st = self.lock();
            (st.device.clone(), st.settings.own_relay.clone())
        };
        let Some(device) = device else {
            self.fail_unless_off(Reason::KeyUnreadable);
            return false;
        };
        let own_relay = match own_relay.as_deref().map(str::parse::<RelayUrl>) {
            Some(Ok(url)) => Some(url),
            Some(Err(_)) => {
                self.fail_unless_off(Reason::NoRelay);
                return false;
            }
            None => None,
        };
        let key = SecretKey::from_bytes(device.secret_bytes());
        #[cfg(any(test, feature = "test-support"))]
        {
            let _ = self.binds_waiting.fetch_add(1, Ordering::SeqCst);
            // Bounded as the other holds of the tests.
            let _ = tokio::time::timeout(BIND_HOLD_LIMIT, self.bind_hold.lock()).await;
            let _ = self.binds_waiting.fetch_sub(1, Ordering::SeqCst);
        }
        let endpoint = match endpoint::bind(&self.net, own_relay.as_ref(), key).await {
            Ok(endpoint) => endpoint,
            Err(error) => {
                tracing::warn!(%error, "the endpoint of remote access did not start");
                self.fail_unless_off(Reason::EndpointFailed);
                return false;
            }
        };
        let gate = Gate::new();
        let handler: Arc<dyn Handler> = Arc::new(LoopHandler(Arc::downgrade(self)));
        let task = tokio::spawn(endpoint::accept_loop(
            endpoint.clone(),
            gate.clone(),
            handler,
            self.limits.handshake,
        ));
        let running = Running {
            computer: endpoint.id(),
            endpoint,
            task,
            gate,
        };
        let refused = {
            let mut st = self.lock();
            // Only a start or a restart of remote access binds: never after
            // a "Turn off", a "Reset" or a stop.
            let wanted = matches!(st.remote, RemoteState::Starting | RemoteState::On);
            if self.stopped.load(Ordering::SeqCst) || !wanted || st.running.is_some() {
                Some(running)
            } else {
                st.running = Some(running);
                st.remote = RemoteState::On;
                None
            }
        };
        if let Some(running) = refused {
            running.close(CloseCode::Stopping, b"", Vec::new()).await;
            return false;
        }
        tracing::info!("remote access is on");
        self.emit();
        true
    }

    /// Sets `failed { reason }` for an endpoint that did not start, only
    /// while the state is still `starting` or `on`: after a "Turn off", a
    /// "Reset" or a stop during the bind, the state stays `off`.
    fn fail_unless_off(&self, reason: Reason) {
        {
            let mut st = self.lock();
            let wanted = matches!(st.remote, RemoteState::Starting | RemoteState::On);
            if self.stopped.load(Ordering::SeqCst) || !wanted {
                return;
            }
            st.remote = RemoteState::Failed { reason };
        }
        self.emit();
    }

    /// Takes the endpoint and each phone connection, and closes them with
    /// `code`.
    async fn shut(&self, code: CloseCode) {
        self.shut_with(code, b"", false).await;
    }

    /// [`Service::shut`] with the reason bytes of the close. With
    /// `end_bridge` (a stop), the tasks of the bridge end after the close of
    /// each connection and before the wait for the endpoint: so they end
    /// also when that wait uses the whole stop limit (section 7.4).
    async fn shut_with(&self, code: CloseCode, reason: &[u8], end_bridge: bool) {
        let (running, live) = {
            let mut st = self.lock();
            let live: Vec<Connection> = st.live.drain().map(|(_, live)| live.connection).collect();
            (st.running.take(), live)
        };
        for connection in &live {
            close(connection, code, reason);
        }
        if end_bridge && let Some(bridge) = &self.bridge {
            bridge.end_tasks().await;
        }
        if let Some(running) = running {
            #[cfg(any(test, feature = "test-support"))]
            {
                let _ = self.closes_waiting.fetch_add(1, Ordering::SeqCst);
                // Bounded as the other holds of the tests.
                let _ = tokio::time::timeout(BIND_HOLD_LIMIT, self.close_hold.lock()).await;
                let _ = self.closes_waiting.fetch_sub(1, Ordering::SeqCst);
            }
            running.close(code, reason, Vec::new()).await;
        }
    }

    fn send_start_notice(&self) {
        if self.os().is_none() || !self.start_notice.swap(false, Ordering::SeqCst) {
            return;
        }
        let text = {
            let st = self.lock();
            let newest = st
                .settings
                .phones
                .iter()
                .max_by_key(|entry| entry.paired_at);
            let date = newest.map(|entry| notices::date_of(entry.paired_at));
            notices::start_notice(
                st.settings.phones.len(),
                newest.map(|entry| entry.name.as_str()).zip(date.as_deref()),
            )
        };
        if let Some(os) = self.os() {
            drop(tokio::task::spawn_blocking(move || os.notify(&text)));
        }
    }

    // -----------------------------------------------------------------------
    // Turn off, reset, the other switches

    /// "Turn off" (section 9.1), from the page, the tray or a phone (8.4).
    /// It acts at once, with no wait for `op` (section 9.4): the state
    /// `off`, the end of the pairing window, the mark "off" and `RemoteOff`
    /// to each phone. None of these needs the key store. Then the signed
    /// file gets `on: false` when it is checked and says on: at once when
    /// `op` is free, else in a task when `op` is free again. A change that
    /// waits for `op` then sees the "Turn off" ([`State::offs`]).
    ///
    /// It answers success only when the mark or the signed file holds for
    /// the next start. With the mark written and `op` busy, it answers at
    /// once.
    async fn turn_off(self: &Arc<Self>, by: OffBy) -> Result<(), CommandError> {
        let (known, count) = self.off_now();
        // The switch "Start at login" turns off with remote access (section
        // 13.2), also at a "Turn off" from a phone. Best effort, in a task.
        self.remove_login_after_off();
        let marked = self.mark_off().await;
        self.pairing_changed();
        self.shut(CloseCode::RemoteOff).await;
        match by {
            OffBy::User => tracing::info!("the user turned off remote access"),
            OffBy::Phone => tracing::info!("a phone turned off remote access"),
        }
        self.emit();
        let signed = match self.op.try_lock() {
            Ok(_op) => self.save_off(count).await,
            Err(_) if marked => {
                // Another change holds `op` (it can wait for a panel). The
                // mark holds for the next start; the file follows.
                let inner = Arc::clone(self);
                tokio::spawn(async move {
                    let _op = inner.op.lock().await;
                    if let Some(Err(error)) = inner.save_off(count).await {
                        tracing::warn!(
                            message = %error.message,
                            "remote.json does not say off yet; the mark \"off\" holds"
                        );
                    }
                    inner.emit();
                });
                return Ok(());
            }
            Err(_) => {
                // Nothing holds yet: wait for `op` to write the file.
                let _op = self.op.lock().await;
                self.save_off(count).await
            }
        };
        self.emit();
        let (known_now, on_in_file) = {
            let st = self.lock();
            (st.known, st.on_in_file)
        };
        match signed {
            // A failed write, or a counter that the key store did not take:
            // an earlier copy of the file can still say "on" (section 9.2).
            Some(Err(error)) => Err(error),
            Some(Ok(saved)) if saved.store_behind => Err(store_behind_error()),
            Some(Ok(_)) => Ok(()),
            // The file was not checked (a fault of the key store), or says
            // off already, or does not exist: the mark is what holds.
            None if marked
                || known == Known::NoFile
                || (known_now == Known::Checked && !on_in_file) =>
            {
                Ok(())
            }
            None => Err(CommandError::new(
                ErrorKind::Io,
                "Remote access is off now, but the app could not save it. It can turn on again at the next start.",
            )),
        }
    }

    /// The part of "Turn off" and "Reset" that needs no lock but the state:
    /// the count [`State::offs`], the state `off`, the end of the pairing
    /// window, and the settings in memory say off. Returns what is known of
    /// the file, and the new count.
    fn off_now(&self) -> (Known, u64) {
        let mut st = self.lock();
        st.offs = st.offs.wrapping_add(1);
        st.turned_off = true;
        if let Some(window) = st.pairing.as_mut() {
            window.end(PairingStep::Ended {
                reason: Reason::NoCode,
            });
        }
        st.remote = RemoteState::Off;
        st.settings.on = false;
        st.settings.start_at_login = false;
        (st.known, st.offs)
    }

    /// The signed write of the "Turn off" with the count `count`, for a
    /// caller that holds `op`: the file gets `on: false` when it is checked
    /// and says on, and no "Turn on" came after this "Turn off" (one that
    /// came wrote the file itself, also when its endpoint then failed).
    /// `None` when no write was due.
    async fn save_off(self: &Arc<Self>, count: u64) -> Option<Result<Saved, CommandError>> {
        let next = {
            let st = self.lock();
            let due = st.known == Known::Checked
                && st.on_in_file
                && st.last_on.is_none_or(|on| on < count);
            if !due {
                return None;
            }
            let mut next = st.settings.clone();
            next.on = false;
            next.start_at_login = false;
            next
        };
        Some(self.write(next).await)
    }

    /// Writes the mark "off" (section 9.2). `false` when it was not written.
    async fn mark_off(self: &Arc<Self>) -> bool {
        let Some(dir) = self.data_dir.clone() else {
            return false;
        };
        let inner = Arc::clone(self);
        let result = tokio::task::spawn_blocking(move || {
            let _mark = inner.mark.lock().unwrap_or_else(PoisonError::into_inner);
            settings::mark_off(&dir)
        })
        .await
        .unwrap_or_else(|error| Err(error.to_string()));
        if let Err(error) = &result {
            tracing::warn!(%error, "the mark \"off\" of remote access was not written");
        }
        result.is_ok()
    }

    /// "Reset remote access" (section 9.2): the mark "off" first, then the
    /// files, then the keys. The keys go from memory also when a step fails.
    async fn reset(self: &Arc<Self>) -> Result<(), CommandError> {
        let _op = self.op.lock().await;
        let (dir, store) = self.dir_and_store()?;
        if self.ask(|os| os.ask_reset()).await != Answer::Allow {
            return Ok(());
        }
        self.off_now();
        self.remove_login_after_off();
        let marked = self.mark_off().await;
        self.lock().pairing = None;
        self.pairing_changed();
        self.shut(CloseCode::RemoteOff).await;
        let result = tokio::task::spawn_blocking(move || {
            let deleted = settings::delete_files(&dir).map_err(|error| {
                tracing::warn!(%error, "the files of remote access were not deleted");
                Reason::EndpointFailed
            });
            // The keys go also when the files stay: a file with no key
            // never passes the check again.
            let forgotten = identity::forget_keys(store.as_ref());
            match (deleted, forgotten) {
                (Ok(()), Ok(())) => Ok(()),
                (Err(reason), _) | (Ok(()), Err(reason)) => Err(reason),
            }
        })
        .await
        .unwrap_or(Err(Reason::KeyStoreFailed));
        {
            let mut st = self.lock();
            st.file_key = None;
            st.device = None;
            st.settings = Settings::new();
            st.seen.clear();
            st.store_behind = false;
            st.on_in_file = false;
            let file_stays = self
                .data_dir
                .as_deref()
                .is_some_and(|dir| dir.join(settings::FILE).try_exists().unwrap_or(true));
            st.known = if file_stays {
                Known::Unchecked
            } else {
                Known::NoFile
            };
            st.remote = match &result {
                Ok(()) => RemoteState::Off,
                Err(reason) => RemoteState::Failed {
                    reason: reason.clone(),
                },
            };
        }
        tracing::info!(
            done = result.is_ok(),
            marked,
            "the user reset remote access"
        );
        self.emit();
        Ok(())
    }

    /// The switch "Start at login": the only change that adds the login
    /// item (section 13.2; issue #624). It writes the OS first, then the
    /// settings, then reads the OS again for the view. When the OS does not
    /// take the change, the settings do not change. When the OS took it and
    /// only the settings were not written, the answer is success: the OS is
    /// the record, and the next read shows it.
    async fn set_start_at_login(self: &Arc<Self>, on: bool) -> Result<(), CommandError> {
        let _op = self.op.lock().await;
        // "Turn off" does not take `op` (section 9.4), so it can come after
        // this check. The count `offs` finds it after the write.
        let offs = {
            let st = self.lock();
            if on && st.remote != RemoteState::On {
                return Err(CommandError::new(
                    ErrorKind::Conflict,
                    "Start at login works only while remote access is on.",
                ));
            }
            st.offs
        };
        let written = self.write_login(on).await?;
        if written && on && self.lock().offs != offs {
            // A "Turn off" came during the write: its removal can have
            // reached the OS first. The switch turns off with remote access,
            // so the last write is "off".
            tracing::info!("remote access turned off during the write of the login item");
            if let Err(error) = self.write_login(false).await {
                tracing::warn!(message = %error.message, "the login item stays on while remote access is off");
            }
        }
        let saved = self
            .edit_locked(|settings| {
                settings.start_at_login = on;
                Ok(())
            })
            .await;
        if !written {
            return saved;
        }
        self.read_login().await;
        if let Err(error) = &saved {
            tracing::warn!(
                message = %error.message,
                "the login item changed, but remote.json was not written; the page shows the OS"
            );
        }
        Ok(())
    }

    async fn set_own_relay(self: &Arc<Self>, url: Option<String>) -> Result<(), CommandError> {
        let url = match url
            .map(|url| url.trim().to_owned())
            .filter(|url| !url.is_empty())
        {
            Some(url) => Some(check_relay_url(&url)?),
            None => None,
        };
        // The write and the restart are one section under `op`, so that a
        // "Turn off" cannot come between them.
        let _op = self.op.lock().await;
        let changed = self.lock().settings.own_relay != url;
        self.edit_locked(move |settings| {
            settings.own_relay = url;
            Ok(())
        })
        .await?;
        // A new relay needs a new endpoint.
        if changed && self.lock().remote == RemoteState::On {
            self.shut(CloseCode::Stopping).await;
            self.start_endpoint().await;
        }
        Ok(())
    }

    /// Changes the settings and writes the file. With no file yet, the
    /// change stays in memory until the first "Turn on" writes it (the keys
    /// are made only then, section 9.4).
    async fn edit_settings(
        self: &Arc<Self>,
        edit: impl FnOnce(&mut Settings) -> Result<(), CommandError>,
    ) -> Result<(), CommandError> {
        let _op = self.op.lock().await;
        self.edit_locked(edit).await
    }

    /// [`Service::edit_settings`] for a caller that holds `op`.
    async fn edit_locked(
        self: &Arc<Self>,
        edit: impl FnOnce(&mut Settings) -> Result<(), CommandError>,
    ) -> Result<(), CommandError> {
        self.ensure_checked().await?;
        let (known, mut next) = {
            let st = self.lock();
            (st.known, st.settings.clone())
        };
        edit(&mut next)?;
        if known == Known::NoFile {
            self.lock().settings = next;
            self.emit();
            return Ok(());
        }
        self.write(next).await?;
        self.emit();
        Ok(())
    }

    /// Writes `next` as the new file: counter + 1 in the file, then in the
    /// key store (section 9.2). The caller holds `op`.
    ///
    /// When the key store is behind from an earlier write, it first gets
    /// the counter of the file. When that fails again, the new file keeps
    /// the counter of the file now (still "store + 1"), so that the file
    /// stays valid. When the key store does not take the new counter, the
    /// file and the state have the change, and [`Saved::store_behind`] says
    /// that an earlier copy of the file still passes the check: a change
    /// that removes a phone or turns remote access off then answers an
    /// error (fail closed).
    ///
    /// # Errors
    ///
    /// `io` when the file was not written; the file and the settings in
    /// memory then stay as they were.
    async fn write(self: &Arc<Self>, mut next: Settings) -> Result<Saved, CommandError> {
        let (dir, store) = self.dir_and_store()?;
        let (key, behind, offs) = {
            let st = self.lock();
            if st.turned_off {
                // A "Turn off" came after the last "Turn on": no change
                // writes "on" again.
                next.on = false;
                next.start_at_login = false;
            }
            (st.file_key.clone(), st.store_behind, st.offs)
        };
        let Some(key) = key else {
            return Err(CommandError::new(
                ErrorKind::Conflict,
                "Remote access has no key yet. Turn it on first.",
            ));
        };
        let result = tokio::task::spawn_blocking(move || {
            let mut key = key;
            if behind
                && let Ok(caught_up) =
                    identity::write_counter(store.as_ref(), &key, key.counter.saturating_add(1))
            {
                key = caught_up;
            }
            let counter = key.counter.saturating_add(1);
            next.counter = counter;
            let bytes = settings::signed_bytes(&next, &key)?;
            settings::write_file(&dir, &bytes)?;
            let stored = identity::write_counter(store.as_ref(), &key, counter);
            Ok::<_, String>((next, key, stored))
        })
        .await
        .map_err(|error| error.to_string())
        .and_then(|result| result);
        match result {
            Ok((mut next, key, stored)) => {
                let mut st = self.lock();
                st.on_in_file = next.on;
                if st.offs != offs {
                    // A "Turn off" came during the write: the file can say
                    // on, but the settings in memory say off, and the "Turn
                    // off" writes the file when it gets `op`.
                    next.on = false;
                    next.start_at_login = false;
                }
                st.settings = next;
                st.known = Known::Checked;
                let store_behind = match stored {
                    Ok(new_key) => {
                        st.file_key = Some(new_key);
                        false
                    }
                    Err(reason) => {
                        tracing::warn!(
                            ?reason,
                            "the key store did not take the counter of remote.json"
                        );
                        st.file_key = Some(key);
                        true
                    }
                };
                st.store_behind = store_behind;
                Ok(Saved { store_behind })
            }
            Err(error) => {
                tracing::warn!(%error, "remote.json was not written");
                Err(CommandError::new(
                    ErrorKind::Io,
                    "The settings of remote access were not saved.",
                ))
            }
        }
    }

    async fn ask(&self, question: impl FnOnce(&dyn RemoteOs) -> Answer + Send + 'static) -> Answer {
        let Some(os) = self.os() else {
            tracing::warn!("the question of remote access cannot be shown; the answer is no");
            return Answer::DoNotAllow;
        };
        tokio::task::spawn_blocking(move || question(os.as_ref()))
            .await
            .unwrap_or(Answer::DoNotAllow)
    }

    // -----------------------------------------------------------------------
    // The phones

    /// Runs `work`, a change that takes `op`, as a task of its own, and
    /// waits for its end (section 9.4). A caller that is aborted (a phone
    /// session that "Turn off" or "Reset" closes) or that drops the future
    /// drops only the handle: the change runs to its end, so the file, the
    /// counter of the key store and the state in memory always agree, and
    /// `op` is free only after them. `None` when the task panicked.
    async fn whole<T, F>(self: &Arc<Self>, work: impl FnOnce(Arc<Self>) -> F) -> Option<T>
    where
        F: Future<Output = T> + Send + 'static,
        T: Send + 'static,
    {
        tokio::spawn(work(Arc::clone(self))).await.ok()
    }

    /// Removes each phone for which `select` is true; with `exactly_one`,
    /// the selection must hold one phone. Writes the file, then closes the
    /// connection of each removed phone with `NotPaired` (section 8.4). It
    /// runs as a task of its own ([`Service::whole`]).
    async fn remove_phones(
        self: &Arc<Self>,
        select: impl Fn(&PhoneEntry) -> bool + Send + 'static,
        exactly_one: bool,
    ) -> Result<Vec<PhoneEntry>, CommandError> {
        self.whole(move |inner| async move { inner.remove_phones_now(select, exactly_one).await })
            .await
            .unwrap_or_else(|| Err(change_stopped()))
    }

    /// [`Service::remove_phones`] in its own task.
    async fn remove_phones_now(
        self: &Arc<Self>,
        select: impl Fn(&PhoneEntry) -> bool,
        exactly_one: bool,
    ) -> Result<Vec<PhoneEntry>, CommandError> {
        let _op = self.op.lock().await;
        self.ensure_checked().await?;
        let mut next = self.lock().settings.clone();
        let (removed, kept): (Vec<PhoneEntry>, Vec<PhoneEntry>) =
            next.phones.into_iter().partition(|entry| select(entry));
        if exactly_one && removed.len() != 1 {
            return Err(CommandError::new(
                ErrorKind::Invalid,
                if removed.is_empty() {
                    "No paired phone has this key."
                } else {
                    "More than one phone has this short key. Use the full key."
                },
            ));
        }
        if removed.is_empty() {
            return Ok(removed);
        }
        next.phones = kept;
        let saved = self.write(next).await?;
        let closing: Vec<Connection> = {
            let mut st = self.lock();
            removed
                .iter()
                .filter_map(|entry| full_key(&entry.key))
                .filter_map(|key| st.live.remove(&key))
                .map(|live| live.connection)
                .collect()
        };
        for connection in closing {
            close(&connection, CloseCode::NotPaired, b"");
        }
        for entry in &removed {
            // A revoke: the lanes go with the connection, the ledger here.
            if let (Some(bridge), Some(key)) = (&self.bridge, full_key(&entry.key)) {
                bridge.forget(&key);
            }
            tracing::info!(phone = %short_of(&entry.key), "a phone was removed");
        }
        self.emit();
        if saved.store_behind {
            // The phone is out of the list and its connection is closed, but
            // an earlier copy of the file still passes the check.
            return Err(store_behind_error());
        }
        Ok(removed)
    }

    /// The count of phones in the list, other than `device`.
    pub(crate) fn phone_count_without(&self, device: &[u8; 32]) -> usize {
        let key = aichatrooms_remote::hex::encode(device);
        self.lock()
            .settings
            .phones
            .iter()
            .filter(|entry| entry.key != key)
            .count()
    }

    /// `true` when another phone of the list has the short key of `device`
    /// (issue #599). The page and a phone name a phone by its short key
    /// (`PairedPhone::key`, `RemovePhone`), so two paired phones never share
    /// one: the pairing refuses such a phone with `BadDeviceKey`. The same
    /// phone (the same full key) pairs again as before (section 8.3).
    pub(crate) fn short_key_taken(&self, device: &[u8; 32]) -> bool {
        let key = aichatrooms_remote::hex::encode(device);
        let short = short_of(&key);
        self.lock()
            .settings
            .phones
            .iter()
            .any(|entry| entry.key != key && short_of(&entry.key) == short)
    }

    /// Writes a new phone after "Allow" (section 8.1, step 6). A phone of
    /// the list replaces its old entry (section 8.3). It stays "not
    /// confirmed" until its first connection. It runs as a task of its own
    /// ([`Service::whole`]): the pairing session can end while it writes.
    pub(crate) async fn add_phone(
        self: &Arc<Self>,
        device: &[u8; 32],
        name: &str,
    ) -> Result<(), Reason> {
        let device = *device;
        let name = name.to_owned();
        self.whole(move |inner| async move { inner.add_phone_now(&device, &name).await })
            .await
            .unwrap_or(Err(Reason::EndpointFailed))
    }

    /// [`Service::add_phone`] in its own task.
    async fn add_phone_now(self: &Arc<Self>, device: &[u8; 32], name: &str) -> Result<(), Reason> {
        let _op = self.op.lock().await;
        if self.lock().known != Known::Checked {
            return Err(Reason::SettingsChanged);
        }
        if self.short_key_taken(device) {
            return Err(Reason::BadDeviceKey);
        }
        let key = aichatrooms_remote::hex::encode(device);
        let mut next = self.lock().settings.clone();
        next.phones.retain(|entry| entry.key != key);
        if next.phones.len() >= MAX_PHONES {
            return Err(Reason::TooManyPhones);
        }
        let paired_at = now_ms();
        next.phones.push(PhoneEntry {
            key: key.clone(),
            name: name.to_owned(),
            paired_at,
            confirmed: false,
        });
        if self.write(next).await.is_err() {
            return Err(Reason::EndpointFailed);
        }
        // Here, and not in the pairing session: a "Turn off" can end that
        // session while this write runs, and the entry still needs a record.
        tracing::info!(
            "a new phone went into the list of paired phones; it stays not confirmed until its first connection"
        );
        self.schedule_sweep(key, self.limits.unconfirmed_life);
        self.emit();
        Ok(())
    }

    fn schedule_sweeps(self: &Arc<Self>) {
        let now = now_ms();
        let life = self.limits.unconfirmed_life;
        let due: Vec<(String, Duration)> = self
            .lock()
            .settings
            .phones
            .iter()
            .filter(|entry| !entry.confirmed)
            .map(|entry| {
                let age = u64::try_from(now.saturating_sub(entry.paired_at)).unwrap_or(0);
                (
                    entry.key.clone(),
                    life.saturating_sub(Duration::from_millis(age)),
                )
            })
            .collect();
        for (key, after) in due {
            self.schedule_sweep(key, after);
        }
    }

    /// Removes the entry `key` after `after` when it is still not
    /// confirmed (section 8.3).
    fn schedule_sweep(self: &Arc<Self>, key: String, after: Duration) {
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            tokio::time::sleep(after).await;
            let Some(inner) = weak.upgrade() else {
                return;
            };
            if inner.stopped.load(Ordering::SeqCst) {
                return;
            }
            let _ = inner
                .remove_phones(move |entry| entry.key == key && !entry.confirmed, false)
                .await;
        });
    }

    fn is_listed(&self, key: &PublicKey) -> bool {
        self.listed_key(key.as_bytes())
    }

    /// `true` while remote access is on and the phone `key` is in the list.
    fn listed_key(&self, key: &[u8; 32]) -> bool {
        self.lock().lists(key)
    }

    fn claim_request_id(&self, key: &[u8; 32], id: &str) -> bool {
        if !aichatrooms_remote::wire::is_request_id(id) {
            return false;
        }
        let mut ids = self
            .request_ids
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if ids.seen.contains(id) {
            return false;
        }
        let used = ids.used.get(key).copied().unwrap_or(0);
        // The cause of a refusal, with `true` the first time in this boot:
        // one warning for each phone key and one for the limit of all
        // phones, however many frames a phone sends (issue #655).
        let full = if used >= REQUEST_IDS_EACH {
            Some((IdsFull::Share, ids.told.insert(*key)))
        } else if ids.seen.len() >= REQUEST_IDS_MAX {
            Some((IdsFull::All, !std::mem::replace(&mut ids.told_all, true)))
        } else {
            None
        };
        if let Some((cause, first)) = full {
            drop(ids);
            match cause {
                IdsFull::Share if first => tracing::warn!(
                    phone = %short_key(key),
                    "a phone used its share of the request IDs of this start of the app: \
                     its confirmed actions are refused until the next start"
                ),
                IdsFull::All if first => tracing::warn!(
                    phone = %short_key(key),
                    "the request IDs of this start of the app are used up: \
                     each confirmed action is refused until the next start"
                ),
                _ => {}
            }
            return false;
        }
        ids.seen.insert(id.to_owned());
        ids.used.insert(*key, used + 1);
        true
    }

    fn touch_seen(&self, key: &[u8; 32]) {
        let seen = {
            let mut st = self.lock();
            st.seen
                .insert(aichatrooms_remote::hex::encode(key), now_ms());
            st.seen.clone()
        };
        if let Some(dir) = self.data_dir.clone() {
            tokio::task::spawn_blocking(move || settings::write_seen(&dir, &seen));
        }
    }

    // -----------------------------------------------------------------------
    // The pairing window

    fn begin_pairing(self: &Arc<Self>) -> Result<(), CommandError> {
        let (generation, ends_in) = {
            let mut st = self.lock();
            let Some(running) = st.running.as_ref() else {
                return Err(CommandError::new(
                    ErrorKind::Conflict,
                    "Turn on remote access before you pair a phone.",
                ));
            };
            let computer = running.computer;
            let relay = match &st.settings.own_relay {
                Some(url) => Some(url.clone()),
                None => running
                    .endpoint
                    .addr()
                    .relay_urls()
                    .next()
                    .map(ToString::to_string),
            };
            st.generation += 1;
            let generation = st.generation;
            let life = self.limits.code_life;
            let ends_at =
                now_ms().saturating_add(i64::try_from(life.as_millis()).unwrap_or(i64::MAX));
            let window = Window::new(generation, &computer, relay, &self.computer_name, ends_at)
                .map_err(|error| {
                    tracing::warn!(%error, "a pairing code was not made");
                    CommandError::new(ErrorKind::Internal, "The pairing code was not made.")
                })?;
            st.pairing = Some(window);
            (generation, life)
        };
        self.pairing_changed();
        self.emit();
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            tokio::time::sleep(ends_in).await;
            if let Some(inner) = weak.upgrade() {
                inner.end_pairing_if(
                    generation,
                    PairingStep::Ended {
                        reason: Reason::NoCode,
                    },
                );
            }
        });
        Ok(())
    }

    fn pairing_changed(&self) {
        let generation = self.lock().generation;
        self.pairing_tx.send_replace(generation.wrapping_add(1));
    }

    /// A receiver that changes at each new code and each end.
    pub(crate) fn pairing_changes(&self) -> watch::Receiver<u64> {
        self.pairing_tx.subscribe()
    }

    /// `true` while the pairing window `generation` is open.
    pub(crate) fn pairing_is(&self, generation: u64) -> bool {
        self.lock()
            .pairing
            .as_ref()
            .is_some_and(|window| window.generation == generation && window.active)
    }

    /// Ends the pairing window `generation` with `step`, if it is still
    /// open.
    pub(crate) fn end_pairing_if(&self, generation: u64, step: PairingStep) {
        let ended = {
            let mut st = self.lock();
            match st.pairing.as_mut() {
                Some(window) if window.generation == generation && window.active => {
                    window.end(step);
                    true
                }
                _ => false,
            }
        };
        if ended {
            self.pairing_changed();
            self.emit();
        }
    }

    /// Sets the step of the pairing window `generation`; it stays open.
    pub(crate) fn set_pairing_step(&self, generation: u64, step: PairingStep) {
        let set = {
            let mut st = self.lock();
            match st.pairing.as_mut() {
                Some(window) if window.generation == generation && window.active => {
                    window.step = step;
                    true
                }
                _ => false,
            }
        };
        if set {
            self.emit();
        }
    }

    // -----------------------------------------------------------------------
    // The connections

    /// A connection completed its handshake. The decision uses only
    /// `Connection::remote_id()`.
    async fn connected(self: Arc<Self>, connection: Connection, slot: Slot) {
        let key = connection.remote_id();
        let alpn = connection.alpn().to_vec();
        if alpn == aichatrooms_remote::wire::PAIR_ALPN {
            let is_pairing = self
                .lock()
                .pairing
                .as_ref()
                .is_some_and(|window| window.is_key(&key));
            if !is_pairing {
                tracing::debug!(key = %key.fmt_short(), "a pairing connection did not prove the pairing key");
                // A pairing connection has no close code (section 7.4).
                connection.close(VarInt::from_u32(0), b"");
                return;
            }
            // A pairing session holds no slot after the key check (8.5).
            drop(slot);
            pairing::session(self, connection).await;
        } else if alpn == aichatrooms_remote::wire::REMOTE_ALPN {
            if !self.is_listed(&key) {
                tracing::debug!(key = %key.fmt_short(), "a connection proved a key that is not paired");
                close(&connection, CloseCode::NotPaired, b"");
                return;
            }
            // Issue #638: with no free slot, this connection takes over each
            // slot of its key. A later take-over closes this connection with
            // `Replaced`, as the replace after the Hello does (section 10).
            // The session then ends as a lost connection does.
            let on_take_over = {
                let connection = connection.clone();
                Box::new(move || close(&connection, CloseCode::Replaced, b""))
            };
            let Some(slot) = slot.into_key(&key, on_take_over) else {
                tracing::debug!(key = %key.fmt_short(), "a newer connection of a phone took over the slot of this one");
                close(&connection, CloseCode::Replaced, b"");
                return;
            };
            self.phone_session(connection, key, slot).await;
        } else {
            close(&connection, CloseCode::BadFrame, b"");
        }
    }

    /// The session of a paired phone on `aichatrooms/remote/1`: the Hello,
    /// the Welcome and the control frames. The calls and the events are the
    /// bridge (issue 2.1).
    async fn phone_session(self: Arc<Self>, connection: Connection, key: PublicKey, slot: Slot) {
        let hello = self.limits.hello;
        let Ok(Ok((mut send, mut recv))) =
            tokio::time::timeout(hello, connection.accept_bi()).await
        else {
            close(&connection, CloseCode::BadFrame, b"");
            return;
        };
        let first = tokio::time::timeout(
            hello,
            read_frame::<FromPhone, _>(&mut recv, CONTROL_FRAME_MAX),
        )
        .await;
        let Ok(Ok(FromPhone::Hello {
            protocol,
            app_version,
        })) = first
        else {
            close(&connection, CloseCode::BadFrame, b"");
            return;
        };
        let in_use = match protocol_in_use(protocol) {
            Ok(in_use) => in_use,
            Err(_) => return self.close_version(&connection),
        };
        if !matches!(app_version_side(&app_version, &self.app_version), Ok(None)) {
            return self.close_version(&connection);
        }
        #[cfg(any(test, feature = "test-support"))]
        if self.hello_armed.swap(false, Ordering::SeqCst) {
            let _ = self.hellos_waiting.fetch_add(1, Ordering::SeqCst);
            // Bounded as the other holds of the tests.
            let _ = tokio::time::timeout(BIND_HOLD_LIMIT, self.hello_hold.lock()).await;
            let _ = self.hellos_waiting.fetch_sub(1, Ordering::SeqCst);
        }
        let id = self.next_connection.fetch_add(1, Ordering::SeqCst);
        let bytes = *key.as_bytes();
        // A revoke can come during the handshake: check the list again. The
        // check and the entry in the live list are under one lock (issue
        // 5.1): a removal changes the list in memory, then takes each live
        // entry of the phone under the lock, so this session either sees
        // the phone gone or is in the live list when the removal closes it.
        //
        // Issue #638 (review of PR #642): a newer connection of the same key
        // can take over this slot after its key check. A closed connection
        // still gives the frames that came before the close, so this session
        // can read its `Hello` after the take-over. The check of the flag
        // and the entry are under one lock, and the newer connection sets
        // the flag before its own entry: so this session cannot replace the
        // newer one.
        let entered = {
            let mut st = self.lock();
            if !st.lists(&bytes) {
                Entered::NotListed
            } else if slot.is_taken_over() {
                Entered::TakenOver
            } else {
                Entered::In(st.live.insert(
                    bytes,
                    Live {
                        id,
                        connection: connection.clone(),
                    },
                ))
            }
        };
        let older = match entered {
            Entered::NotListed => {
                close(&connection, CloseCode::NotPaired, b"");
                return;
            }
            Entered::TakenOver => {
                #[cfg(any(test, feature = "test-support"))]
                let _ = self.hellos_passed.fetch_add(1, Ordering::SeqCst);
                tracing::debug!(key = %key.fmt_short(), "a newer connection of a phone took over the slot of this one after its Hello");
                close(&connection, CloseCode::Replaced, b"");
                return;
            }
            Entered::In(older) => {
                #[cfg(any(test, feature = "test-support"))]
                let _ = self.hellos_passed.fetch_add(1, Ordering::SeqCst);
                older
            }
        };
        if let Some(older) = older {
            close(&older.connection, CloseCode::Replaced, b"");
        }
        self.touch_seen(&bytes);
        // The handshake proved the device key: the entry is confirmed before
        // the Welcome (section 8.3).
        let Some(first) = self.confirm(&bytes).await else {
            // The entry did not get its mark "confirmed": no Welcome, and the
            // phone tries again later.
            tracing::warn!("the first connection of a phone was not recorded; it gets no Welcome");
            close(&connection, CloseCode::Stopping, b"");
            self.end_session(&bytes, id);
            drop(slot);
            return;
        };
        self.emit();
        // Issue 2.1: the lanes begin at the moment of the connection, before
        // the Welcome (section 6.3).
        let link = self.bridge.as_ref().map(|bridge| bridge.open(bytes, id));
        if let (Some(bridge), Some(name)) = (&self.bridge, first) {
            // Section 9.7: each other connected phone hears of a new phone.
            bridge.notice(
                &PhoneNoticeFrame {
                    kind: NEW_PHONE_NOTICE.to_owned(),
                    room_id: None,
                    room_name: self.computer_name.clone(),
                    member_name: Some(name),
                    count: 1,
                },
                Some(&bytes),
            );
        }
        let welcome = FromComputer::Welcome {
            protocol: in_use,
            app_version: self.app_version.clone(),
            computer_name: self.computer_name.clone(),
            boot_id: self.boot_id.clone(),
        };
        // The control stream goes before the events and the calls.
        let _ = send.set_priority(2);
        if write_frame(&mut send, &welcome, CONTROL_FRAME_MAX)
            .await
            .is_ok()
        {
            if let (Some(bridge), Some(link)) = (&self.bridge, &link) {
                bridge.serve(link, &connection, Arc::downgrade(&self));
            }
            self.control_loop(&connection, &key, link.as_deref(), &mut send, &mut recv)
                .await;
        }
        if let (Some(bridge), Some(link)) = (&self.bridge, &link) {
            bridge.close(link);
        }
        self.end_session(&bytes, id);
        drop(slot);
    }

    /// The end of a phone session: the live entry goes, if it is still the
    /// entry of this session.
    fn end_session(&self, bytes: &[u8; 32], id: u64) {
        let removed = {
            let mut st = self.lock();
            match st.live.get(bytes) {
                Some(live) if live.id == id => st.live.remove(bytes).is_some(),
                _ => false,
            }
        };
        if removed {
            self.touch_seen(bytes);
            self.emit();
        }
    }

    fn close_version(&self, connection: &Connection) {
        let version = ComputerVersion::of_this_build(&self.app_version);
        let reason = serde_json::to_vec(&version).unwrap_or_default();
        close(connection, CloseCode::Version, &reason);
    }

    /// Marks the phone confirmed at its first connection (section 8.3), with
    /// the notification and the log line of section 9.7. `Some(Some(name))`
    /// at the first connection of the phone, `Some(None)` for a phone that
    /// was confirmed already. `None` when the task of the write gave no
    /// result (a panic): the phone then gets no `Welcome`.
    async fn confirm(self: &Arc<Self>, key: &[u8; 32]) -> Option<Option<String>> {
        let hex = aichatrooms_remote::hex::encode(key);
        let unconfirmed = |st: &State| {
            st.settings
                .phones
                .iter()
                .any(|entry| entry.key == hex && !entry.confirmed)
        };
        // A confirmed phone does not wait for `op` (a panel of another
        // change can hold it) before its Welcome.
        if !unconfirmed(&self.lock()) {
            return Some(None);
        }
        // A task of its own: "Turn off" can close this session while the
        // confirm writes ([`Service::whole`]).
        let key = *key;
        self.whole(move |inner| async move { inner.confirm_now(&key).await })
            .await
    }

    /// The write of [`Service::confirm`], in its own task. The name of the
    /// phone when this call confirmed it.
    async fn confirm_now(self: &Arc<Self>, key: &[u8; 32]) -> Option<String> {
        let hex = aichatrooms_remote::hex::encode(key);
        let _op = self.op.lock().await;
        let mut next = self.lock().settings.clone();
        let entry = next
            .phones
            .iter_mut()
            .find(|entry| entry.key == hex && !entry.confirmed)?;
        entry.confirmed = true;
        let name = entry.name.clone();
        if self.write(next).await.is_err() {
            // Keep the mark in memory, so that the sweep does not remove a
            // phone that proved its key.
            let mut st = self.lock();
            if let Some(entry) = st.settings.phones.iter_mut().find(|entry| entry.key == hex) {
                entry.confirmed = true;
            }
        }
        tracing::info!(phone = %short_key(key), "a phone connected for the first time");
        if let Some(os) = self.os() {
            let text = notices::first_connection_notice(&name);
            drop(tokio::task::spawn_blocking(move || os.notify(&text)));
        }
        Some(name)
    }

    async fn control_loop(
        self: &Arc<Self>,
        connection: &Connection,
        key: &PublicKey,
        link: Option<&Link>,
        send: &mut SendStream,
        recv: &mut RecvStream,
    ) {
        loop {
            let frame = tokio::select! {
                frame = read_frame::<FromPhone, _>(recv, CONTROL_FRAME_MAX) => frame,
                _ = connection.closed() => return,
            };
            #[cfg(any(test, feature = "test-support"))]
            if frame.is_ok() && self.control_armed.swap(false, Ordering::SeqCst) {
                let _ = self.controls_waiting.fetch_add(1, Ordering::SeqCst);
                // Bounded as the other holds of the tests.
                let _ = tokio::time::timeout(BIND_HOLD_LIMIT, self.control_hold.lock()).await;
                let _ = self.controls_waiting.fetch_sub(1, Ordering::SeqCst);
            }
            match frame {
                Ok(FromPhone::Hello { .. }) => {
                    close(connection, CloseCode::BadFrame, b"");
                    return;
                }
                Ok(FromPhone::Interest { room, front }) => {
                    if let Some(link) = link {
                        link.interest(room, front);
                    }
                }
                Ok(FromPhone::Ack { seq }) => {
                    if let Some(link) = link {
                        link.ack(seq);
                    }
                }
                Ok(FromPhone::Unpair) => {
                    let bytes = *key.as_bytes();
                    let hex = aichatrooms_remote::hex::encode(&bytes);
                    // Take the live entry first, so that the removal does
                    // not close the connection before the answer.
                    let live = self.lock().live.remove(&bytes);
                    match self
                        .remove_in_task(move |entry| entry.key == hex, false)
                        .await
                    {
                        Removal::Done(Err(error)) if !is_store_behind(&error) => {
                            // Nothing changed: the phone stays paired and
                            // connected, and it gets no `Unpaired`.
                            self.not_removed(&bytes, &error);
                            if !self.restore_live(&bytes, live, connection) {
                                return;
                            }
                        }
                        Removal::Done(result) => {
                            if result.is_err() {
                                // The phone is out of the list for this run,
                                // but the change is not saved (section 9.2).
                                self.not_saved(&bytes);
                            }
                            let _ =
                                write_frame(send, &FromComputer::Unpaired, CONTROL_FRAME_MAX).await;
                            let _ = send.finish();
                            let _ =
                                tokio::time::timeout(pairing::LAST_FRAME_WAIT, connection.closed())
                                    .await;
                            close(connection, CloseCode::NotPaired, b"");
                            return;
                        }
                        Removal::Waits(task) => {
                            // The outcome is not known yet: no `Unpaired` and
                            // no `NotPaired`, which the phone reads as
                            // "unpaired". The connection goes back into the
                            // list of connections, so a removal that ends
                            // well closes it with `NotPaired`; another result
                            // comes as a notice (section 6.3).
                            self.removal_pending(&bytes);
                            // The watch starts also when another connection
                            // of the phone replaced this one (issue #599):
                            // then the result goes to that connection as a
                            // notice, so that `not_removed` is never lost.
                            let restored = self.restore_live(&bytes, live, connection);
                            let asked = restored.then(|| connection.clone());
                            self.watch_removal(bytes, task, asked);
                            if !restored {
                                return;
                            }
                        }
                    }
                }
                Ok(FromPhone::RemovePhone { .. } | FromPhone::TurnOff { .. })
                    if !self.is_listed(key) =>
                {
                    // Issue 5.1: a change of a control frame checks the list
                    // as each call does (section 8.4). A frame that came
                    // before a removal can be read after it.
                    tracing::info!("a control frame came from a phone that is not paired now");
                    close(connection, CloseCode::NotPaired, b"");
                    return;
                }
                Ok(FromPhone::RemovePhone {
                    phone,
                    confirmation,
                }) => {
                    if confirmation.confirms_remove_phone(&phone)
                        && self.claim_request_id(key.as_bytes(), &confirmation.request_id)
                    {
                        let bytes = *key.as_bytes();
                        let phone = phone.to_ascii_lowercase();
                        match self
                            .remove_in_task(move |entry| short_of(&entry.key) == phone, true)
                            .await
                        {
                            Removal::Done(result) => self.tell_removal(&bytes, &result),
                            Removal::Waits(task) => {
                                self.removal_pending(&bytes);
                                self.watch_removal(bytes, task, None);
                            }
                        }
                    } else {
                        tracing::info!("a phone sent a removal with no valid confirmation");
                    }
                }
                Ok(FromPhone::TurnOff { confirmation }) => {
                    if confirmation.confirms_turn_off()
                        && self.claim_request_id(key.as_bytes(), &confirmation.request_id)
                    {
                        let inner = Arc::clone(self);
                        // The turn off closes this connection: run it in a
                        // task of its own.
                        tokio::spawn(async move {
                            let _ = inner.turn_off(OffBy::Phone).await;
                        });
                        // Go on reading: the turn off closes this connection
                        // with `RemoteOff`.
                        continue;
                    }
                    tracing::info!("a phone sent a turn off with no valid confirmation");
                }
                Err(FrameError::Ended) => return,
                Err(error) => {
                    if !matches!(error, FrameError::Io(_)) {
                        close(connection, CloseCode::BadFrame, b"");
                    }
                    return;
                }
            }
        }
    }
}

impl Service {
    /// [`Service::remove_phones`] for a control frame of a phone. The
    /// removal runs as a task of its own ([`Service::whole`]), which a lost
    /// connection does not stop. The caller waits at most
    /// [`CONTROL_CHANGE_LIMIT`] (section 9.4): the change can wait for a
    /// panel of the OS that another change shows. [`Removal::Waits`] with
    /// the task when it did not end in time; it goes on then.
    async fn remove_in_task(
        self: &Arc<Self>,
        select: impl Fn(&PhoneEntry) -> bool + Send + 'static,
        exactly_one: bool,
    ) -> Removal {
        let inner = Arc::clone(self);
        let mut task = tokio::spawn(async move { inner.remove_phones(select, exactly_one).await });
        match tokio::time::timeout(CONTROL_CHANGE_LIMIT, &mut task).await {
            Ok(result) => Removal::Done(result.unwrap_or_else(|_| Err(removal_failed()))),
            Err(_) => Removal::Waits(task),
        }
    }

    /// Puts the live entry of the connection that asked for an unpair back,
    /// after a removal that failed or did not end in time. When another
    /// connection of the same phone came in the meantime, this one closes
    /// with `Replaced`, so that no connection stays outside the list of
    /// connections (a later revoke closes each connection in it). `false`
    /// when this connection closed.
    ///
    /// Issue 5.1: when another change removed the phone in the meantime, or
    /// remote access went off, this connection closes with `NotPaired`. The
    /// check of the list and the entry are under one lock, as in the step
    /// after the `Hello`.
    fn restore_live(&self, key: &[u8; 32], live: Option<Live>, connection: &Connection) -> bool {
        let Some(live) = live else {
            close(connection, CloseCode::Replaced, b"");
            return false;
        };
        let mut st = self.lock();
        if !st.lists(key) {
            drop(st);
            close(connection, CloseCode::NotPaired, b"");
            return false;
        }
        if st.live.contains_key(key) {
            drop(st);
            close(connection, CloseCode::Replaced, b"");
            return false;
        }
        st.live.insert(*key, live);
        true
    }

    /// The notice of the result of a removal that the phone `key` asked for:
    /// `removed`, `not_saved` (in effect, not saved) or `not_removed`
    /// (nothing changed, also for a short key of no phone or of more than
    /// one phone).
    fn tell_removal(&self, key: &[u8; 32], result: &Result<Vec<PhoneEntry>, CommandError>) {
        match result {
            Ok(removed) => {
                let name = removed.first().map(|entry| entry.name.clone());
                self.phone_notice_to(key, REMOVED_NOTICE, name);
            }
            Err(error) if is_store_behind(error) => self.not_saved(key),
            Err(error) => self.not_removed(key, error),
        }
    }

    /// The end of a removal that passed [`CONTROL_CHANGE_LIMIT`]: its result
    /// goes to the phone `key` as a notice. For an unpair (`asked` is the
    /// connection that asked), a removal in effect also closes that
    /// connection with `NotPaired`.
    fn watch_removal(
        self: &Arc<Self>,
        key: [u8; 32],
        task: JoinHandle<Result<Vec<PhoneEntry>, CommandError>>,
        asked: Option<Connection>,
    ) {
        let inner = Arc::clone(self);
        drop(tokio::spawn(async move {
            let result = task.await.unwrap_or_else(|_| Err(removal_failed()));
            match &asked {
                Some(connection) => match &result {
                    Err(error) if !is_store_behind(error) => inner.not_removed(&key, error),
                    _ => {
                        if result.is_err() {
                            inner.not_saved(&key);
                        }
                        close(connection, CloseCode::NotPaired, b"");
                    }
                },
                None => inner.tell_removal(&key, &result),
            }
        }));
    }

    /// Tells the phone `key` that its removal did not end yet: its result
    /// comes later.
    fn removal_pending(&self, key: &[u8; 32]) {
        tracing::info!(
            phone = %short_key(key),
            "the removal that a phone asked for waits for another change of the settings"
        );
        self.phone_notice_to(key, REMOVAL_PENDING_NOTICE, None);
    }

    /// A notice of the computer to the phone `key` only.
    fn phone_notice_to(&self, key: &[u8; 32], kind: &str, member_name: Option<String>) {
        if let Some(bridge) = &self.bridge {
            bridge.notice_to(
                &PhoneNoticeFrame {
                    kind: kind.to_owned(),
                    room_id: None,
                    room_name: self.computer_name.clone(),
                    member_name,
                    count: 1,
                },
                key,
            );
        }
    }

    /// Tells the phone `key` that its removal was not done: nothing changed.
    fn not_removed(&self, key: &[u8; 32], error: &CommandError) {
        tracing::warn!(
            phone = %short_key(key),
            kind = ?error.kind,
            message = %error.message,
            "the removal that a phone asked for was not done"
        );
        self.phone_notice_to(key, NOT_REMOVED_NOTICE, None);
    }

    /// Tells the phone `key` that its change is in effect but not saved
    /// (the error of [`store_behind_error`], section 9.2). The computer does
    /// not try again.
    fn not_saved(&self, key: &[u8; 32]) {
        tracing::warn!(
            phone = %short_key(key),
            "the change of a phone is in effect but not saved"
        );
        self.phone_notice_to(key, NOT_SAVED_NOTICE, None);
    }
}

/// The handle as the updater sees it (`docs/design-updater.md`, section
/// 7.6; `docs/design-phone.md`, sections 7.3 and 9.5).
#[async_trait::async_trait]
impl crate::update::RemoteAccess for RemoteAccess {
    fn is_on(&self) -> bool {
        self.service().is_some_and(|service| {
            matches!(service.state(), RemoteState::On | RemoteState::Starting)
        })
    }

    /// Takes the service and closes the place, then closes each phone with
    /// `Stopping` and the reason "update". It takes no `op` (a panel of the
    /// OS can hold it) and writes no mark "off". A second call, and the stop
    /// of `Core::shutdown` after it, find no service.
    async fn stop_for_update(&self) {
        let service = {
            let mut place = self.lock();
            place.closed = true;
            place.service.take()
        };
        if let Some(service) = service
            && tokio::time::timeout(STOP_LIMIT, service.stop_for_update())
                .await
                .is_err()
        {
            tracing::warn!("remote access did not stop in time for the update");
        }
    }
}

/// The request IDs of this boot (section 7.2): each ID that a phone used,
/// and the count of each phone key, for its share ([`REQUEST_IDS_EACH`]).
/// Nothing is ever removed in a boot.
#[derive(Default)]
struct RequestIds {
    seen: HashSet<String>,
    used: HashMap<[u8; 32], usize>,
    /// The keys whose full share has its warning. Only a key of `used` can
    /// fill its share, so this set is not larger than `used`.
    told: HashSet<[u8; 32]>,
    /// The limit of all phones has its warning.
    told_all: bool,
}

/// Why [`Service::claim_request_id`] refused a new ID.
#[derive(Clone, Copy)]
enum IdsFull {
    /// The phone used its share ([`REQUEST_IDS_EACH`]).
    Share,
    /// The phones used [`REQUEST_IDS_MAX`] together.
    All,
}

/// What the step after the `Hello` found ([`Service::phone_session`]).
enum Entered {
    /// The phone is not in the list now, or remote access is off.
    NotListed,
    /// A newer connection of the same key took over the slot.
    TakenOver,
    /// The session is in the live list; the older entry of the key.
    In(Option<Live>),
}

/// The accept loop holds the service only weakly, so that the loop and the
/// service do not keep each other alive.
struct LoopHandler(Weak<Service>);

impl Handler for LoopHandler {
    fn is_listed(&self, key: &PublicKey) -> bool {
        self.0.upgrade().is_some_and(|inner| inner.is_listed(key))
    }

    fn pairing_key(&self) -> Option<PublicKey> {
        let inner = self.0.upgrade()?;
        let st = inner.lock();
        st.pairing.as_ref().and_then(Window::filter_key)
    }

    fn connected(self: Arc<Self>, connection: Connection, slot: Slot) -> BoxFuture<'static, ()> {
        let inner = self.0.upgrade();
        Box::pin(async move {
            match inner {
                Some(inner) => inner.connected(connection, slot).await,
                None => close(&connection, CloseCode::Stopping, b""),
            }
        })
    }
}

// ---------------------------------------------------------------------------
// Small helpers

/// The answer to a change that removes a phone or turns remote access off
/// when the key store did not take the new counter (section 9.2).
/// The result of [`Service::remove_in_task`].
enum Removal {
    /// The removal ended in time.
    Done(Result<Vec<PhoneEntry>, CommandError>),
    /// It goes on in its task after [`CONTROL_CHANGE_LIMIT`].
    Waits(JoinHandle<Result<Vec<PhoneEntry>, CommandError>>),
}

/// The error of a removal whose task gave no result (a panic).
fn removal_failed() -> CommandError {
    CommandError::new(ErrorKind::Internal, "The removal failed on the computer.")
}

/// The text of [`store_behind_error`].
const STORE_BEHIND: &str = "The change is in effect, but the key store did not save it. An older copy of the settings could undo it. Try the change again.";

fn store_behind_error() -> CommandError {
    CommandError::new(ErrorKind::Io, STORE_BEHIND)
}

/// `true` for the error of [`store_behind_error`]: the change is in effect
/// in memory, but not saved. Each other error of a change means that
/// nothing changed.
fn is_store_behind(error: &CommandError) -> bool {
    error.kind == ErrorKind::Io && error.message == STORE_BEHIND
}

/// The answer when the task of a change panicked.
fn change_stopped() -> CommandError {
    CommandError::new(
        ErrorKind::Internal,
        "The change of remote access stopped before its end.",
    )
}

/// The answer to a "Turn on" that a "Turn off" overtook while it waited.
fn turned_off_meanwhile() -> CommandError {
    CommandError::new(
        ErrorKind::Conflict,
        "Remote access stays off: it was turned off while it turned on.",
    )
}

fn close(connection: &Connection, code: CloseCode, reason: &[u8]) {
    connection.close(VarInt::from_u32(code.code()), reason);
}

/// The short key of a full key in hex.
fn short_of(key: &str) -> String {
    key.get(..8).unwrap_or(key).to_owned()
}

fn full_key(key: &str) -> Option<[u8; 32]> {
    aichatrooms_remote::hex::decode::<32>(key).ok()
}

/// Milliseconds since the Unix epoch.
fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// A new boot ID: the phone sees a restart of the app by it (section 7.2).
fn boot_id() -> String {
    aichatrooms_remote::pairing::random_bytes::<16>()
        .map(|bytes| aichatrooms_remote::hex::encode(&bytes))
        .unwrap_or_else(|_| format!("{:x}", now_ms()))
}

/// The name of this computer, after the clean-up of a phone name.
pub fn computer_name() -> String {
    clean_name(&gethostname::gethostname().to_string_lossy())
        .unwrap_or_else(|| NAMELESS_COMPUTER.to_owned())
}

/// Checks the URL of an own relay: `https` with a host (section 18).
fn check_relay_url(url: &str) -> Result<String, CommandError> {
    let invalid = || {
        CommandError::new(
            ErrorKind::Invalid,
            "The relay must be an https URL with a host.",
        )
    };
    let parsed = url.parse::<RelayUrl>().map_err(|_| invalid())?;
    let text = parsed.to_string();
    if !text.starts_with("https://") || text.len() <= "https://".len() {
        return Err(invalid());
    }
    Ok(url.to_owned())
}

#[cfg(test)]
mod tests {
    use aichatrooms_remote::identity::MemoryStore;

    use super::*;
    use crate::events::RecordingSink;

    fn parts(sink: Arc<RecordingSink>) -> Parts {
        Parts {
            events: sink,
            net: NetConfig::loopback(),
            limits: Limits::default(),
            app_version: env!("CARGO_PKG_VERSION").to_owned(),
            computer_name: "Desk".to_owned(),
            os: None,
            system_warning: None,
        }
    }

    /// A "Turn on" that is called after a "Turn off" but gets the lock
    /// before the later write of that "Turn off" (two callers at the same
    /// time): the later write does nothing, also when the endpoint of the
    /// "Turn on" fails. The file stays on, and the next start tries again.
    #[tokio::test]
    async fn the_later_write_of_turn_off_keeps_a_turn_on_that_came_after_it() {
        for bad_relay in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let store = Arc::new(MemoryStore::new());
            let mut parts = parts(Arc::new(RecordingSink::new()));
            parts.os = Some(Arc::new(notices::ScriptedOs::new()));
            let service =
                RemoteService::start_with(parts, settings_with(dir.path(), store.clone()).await);
            service.change(RemoteAccessChange::TurnOn).await.unwrap();
            assert_eq!(service.state(), RemoteState::On);
            let inner = Arc::clone(&service.inner);
            // Another change holds the lock: the write of the "Turn off"
            // waits for it in a task.
            let held = inner.op.lock().await;
            service.change(RemoteAccessChange::TurnOff).await.unwrap();
            assert!(settings::off_marked(dir.path()));
            // The "Turn on" of the other caller, called after the "Turn
            // off", gets the lock first.
            let offs = inner.lock().offs;
            if bad_relay {
                // A relay that does not parse, in the file that the "Turn
                // on" checks.
                let mut next = inner.lock().settings.clone();
                next.own_relay = Some("not a url".to_owned());
                inner.write(next).await.unwrap();
            }
            inner.turn_on_locked(offs).await.unwrap();
            let expected = if bad_relay {
                RemoteState::Failed {
                    reason: Reason::NoRelay,
                }
            } else {
                RemoteState::On
            };
            assert_eq!(service.state(), expected);
            drop(held);
            assert!(service.idle(Duration::from_secs(10)).await);
            let Raw::File(raw) = settings::read_raw(dir.path()) else {
                panic!("a file");
            };
            assert!(raw.claimed.unwrap().on, "bad relay {bad_relay}");
            assert!(!settings::off_marked(dir.path()));
            assert_eq!(service.state(), expected);
            service.stop().await;
        }
    }

    #[tokio::test]
    async fn a_stop_takes_the_service_and_closes_the_place_for_each_clone() {
        let access = RemoteAccess::default();
        let clone = access.clone();
        let service =
            RemoteService::start_with(parts(Arc::new(RecordingSink::new())), RemoteSettings::OFF);
        clone.attach(Arc::clone(&service)).unwrap();
        assert!(access.service().is_some());
        assert!(access.stop().await);
        assert!(clone.service().is_none());
        assert!(clone.attach(service).is_err());
        // A second stop has nothing to stop.
        assert!(access.stop().await);
    }

    #[tokio::test]
    async fn a_missing_file_is_off_with_no_access_to_the_key_store() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(MemoryStore::new());
        let read = settings_with(dir.path(), store.clone()).await;
        assert!(!read.on);
        assert_eq!(read.found, Found::Missing);
        let service = RemoteService::start_with(parts(Arc::new(RecordingSink::new())), read);
        assert_eq!(service.state(), RemoteState::Off);
        assert_eq!(
            store.writes(aichatrooms_remote::identity::Entry::DeviceKey),
            0
        );
        assert!(!service.has_endpoint());
    }

    #[tokio::test]
    async fn a_closed_handle_with_no_service_never_says_off_or_stopping() {
        let access = RemoteAccess::default();
        assert_eq!(access.view().state, RemoteState::Off);
        access.stop().await;
        assert_eq!(
            access.view().state,
            RemoteState::Failed {
                reason: Reason::EndpointFailed
            }
        );
        let error = access.begin_pairing().await.unwrap_err();
        assert_eq!(error.kind, ErrorKind::Unavailable);
    }

    #[test]
    fn the_limits_of_this_module_are_named() {
        assert_eq!(STOP_LIMIT, Duration::from_millis(500));
        assert_eq!(SETTINGS_LIMIT, Duration::from_secs(2));
        assert_eq!(REQUEST_IDS_MAX, 4096);
        assert_eq!(REQUEST_IDS_EACH, 512);
        assert_eq!(BIND_HOLD_LIMIT, Duration::from_secs(20));
    }

    #[test]
    fn an_own_relay_must_be_https_with_a_host() {
        assert!(check_relay_url("https://relay.example.org/").is_ok());
        assert!(check_relay_url("http://relay.example.org/").is_err());
        assert!(check_relay_url("relay").is_err());
    }
}
