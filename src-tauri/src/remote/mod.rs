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

pub mod endpoint;
pub mod identity;
pub mod notices;
pub mod pairing;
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

use self::endpoint::{Gate, Handler, Limits, NetConfig, Slot};
use self::notices::{Answer, RemoteOs};
use self::pairing::Window;
use self::settings::{PhoneEntry, Raw, Settings};
use crate::error::{CommandError, ErrorKind};
use crate::events::{EventSink, UiEvent};
use crate::state::Core;

/// The close of a connection of a phone that has no free slot (section 8.5).
/// It is not a code of [`CloseCode`] (section 7.3): the phone tries again.
pub const NO_FREE_SLOT: VarInt = VarInt::from_u32(0);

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
        data_dir: None,
        key_store: None,
    };
}

/// Reads the settings of remote access from `<data_dir>/remote.json`, in a
/// blocking task. It does not touch the key store. It never fails: each
/// fault means "off". The caller gives it a time limit ([`SETTINGS_LIMIT`]).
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
    let raw = tokio::task::spawn_blocking(move || settings::read_raw(&dir))
        .await
        .unwrap_or(Raw::Unreadable);
    let mut out = RemoteSettings {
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
                start_at_login: false,
                stay_awake: StayAwake::default(),
                own_relay: None,
                phones: Vec::new(),
                pairing: None,
            },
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
    /// own, in the state `Starting` (section 9.4). It holds no reference to
    /// the core.
    pub fn start(core: &Arc<Core>, settings: RemoteSettings) -> Arc<Self> {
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
        };
        Self::start_parts(parts, settings)
    }

    /// [`RemoteService::start`] with the parts of a test.
    #[cfg(any(test, feature = "test-support"))]
    pub fn start_with(parts: Parts, settings: RemoteSettings) -> Arc<Self> {
        Self::start_parts(parts, settings)
    }

    fn start_parts(parts: Parts, settings: RemoteSettings) -> Arc<Self> {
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
            boot_id: boot_id(),
            os: Mutex::new(parts.os),
            state: Mutex::new(State {
                remote: initial.clone(),
                known: if settings.found == Found::Missing {
                    Known::NoFile
                } else {
                    Known::Unchecked
                },
                ..State::default()
            }),
            op: tokio::sync::Mutex::new(()),
            stopped: AtomicBool::new(false),
            start_notice: AtomicBool::new(false),
            next_connection: AtomicU64::new(1),
            pairing_tx,
            request_ids: Mutex::new(HashSet::new()),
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
    /// and the endpoint ends (section 7.3). It does not wait for a task of
    /// the key store. `Core::shutdown` gives it [`STOP_LIMIT`].
    pub async fn stop(&self) {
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
        self.inner.shut(CloseCode::Stopping).await;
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
        let inner = &self.inner;
        match change {
            RemoteAccessChange::TurnOn => inner.turn_on().await?,
            RemoteAccessChange::TurnOff => inner.turn_off(OffBy::User).await?,
            RemoteAccessChange::StartAtLogin { on } => inner.set_start_at_login(on).await?,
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
                |entry| entry.key == key || short_of(&entry.key) == key,
                true,
            )
            .await?;
        Ok(self.inner.view())
    }

    /// `true` when `id` is a request ID that this boot did not see, and
    /// keeps it (section 7.2). Issue 2.1 uses the same list for the IDs of
    /// the calls.
    pub fn claim_request_id(&self, id: &str) -> bool {
        self.inner.claim_request_id(id)
    }

    /// The boot ID of the Welcome.
    pub fn boot_id(&self) -> &str {
        &self.inner.boot_id
    }
}

#[cfg(any(test, feature = "test-support"))]
impl RemoteService {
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
        }
    }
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
    async fn close(self, code: CloseCode, live: Vec<Connection>) {
        for connection in &live {
            close(connection, code, b"");
        }
        self.task.abort();
        self.endpoint.close().await;
    }
}

enum OffBy {
    User,
    Phone,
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
    boot_id: String,
    os: Mutex<Option<Arc<dyn RemoteOs>>>,
    state: Mutex<State>,
    /// Each change of the settings holds it, so that two changes never
    /// write the file at the same time. The stop does not take it.
    op: tokio::sync::Mutex<()>,
    stopped: AtomicBool,
    /// The notification of the start is due (section 9.7).
    start_notice: AtomicBool,
    next_connection: AtomicU64,
    pairing_tx: watch::Sender<u64>,
    request_ids: Mutex<HashSet<String>>,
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
        RemoteAccessView {
            state: st.remote.clone(),
            start_at_login: checked && st.settings.start_at_login,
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

    /// The start of the app with remote access on in the file.
    async fn start_from_file(self: Arc<Self>) {
        let _op = self.op.lock().await;
        if self.stopped.load(Ordering::SeqCst) {
            return;
        }
        match self.check_file(false).await {
            Ok(()) => {}
            Err(reason) => {
                self.set_remote(RemoteState::Failed { reason });
                return;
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

    /// Reads the keys and checks the file in a blocking task, with no lock
    /// held (section 9.4). With `make`, a missing file is a first start:
    /// the keys are made, and the settings in memory stay.
    async fn check_file(self: &Arc<Self>, make: bool) -> Result<(), Reason> {
        let (dir, store) = self.dir_and_store().map_err(|_| Reason::EndpointFailed)?;
        let result = tokio::task::spawn_blocking(move || {
            let raw = settings::read_raw(&dir);
            let file_exists = !matches!(raw, Raw::Missing);
            if !file_exists && !make {
                return Ok((None, None));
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
            let mut file_key = keys.file.clone();
            // A write stopped between its two steps: finish it.
            if let Some(checked) = checked.as_ref().filter(|checked| checked.store_behind)
                && let Ok(key) =
                    identity::write_counter(store.as_ref(), &keys.file, checked.settings.counter)
            {
                file_key = key;
            }
            Ok((Some((keys.device, file_key)), checked.map(|c| c.settings)))
        })
        .await
        .map_err(|_| Reason::KeyStoreFailed)?;
        match &result {
            Ok(_) => tracing::info!("the key store of remote access answered"),
            Err(reason) => tracing::warn!(?reason, "remote access did not get its keys"),
        }
        let (keys, checked) = result?;
        let mut st = self.lock();
        if let Some((device, file_key)) = keys {
            st.device = Some(device);
            st.file_key = Some(file_key);
        }
        match checked {
            Some(settings) => {
                st.settings = settings;
                st.known = Known::Checked;
            }
            None => st.known = Known::NoFile,
        }
        st.seen = self
            .data_dir
            .as_deref()
            .map(settings::read_seen)
            .unwrap_or_default();
        drop(st);
        self.schedule_sweeps();
        Ok(())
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

    async fn turn_on(self: &Arc<Self>) -> Result<(), CommandError> {
        let _op = self.op.lock().await;
        if matches!(self.lock().remote, RemoteState::On | RemoteState::Starting) {
            return Ok(());
        }
        self.dir_and_store()?;
        if self.ask(|os| os.ask_turn_on()).await != Answer::Allow {
            tracing::info!("the user did not allow remote access");
            return Ok(());
        }
        self.set_remote(RemoteState::Starting);
        if let Err(reason) = self.check_file(true).await {
            self.set_remote(RemoteState::Failed { reason });
            return Ok(());
        }
        let mut next = self.lock().settings.clone();
        next.on = true;
        if let Err(error) = self.write(next).await {
            self.set_remote(RemoteState::Failed {
                reason: Reason::EndpointFailed,
            });
            return Err(error);
        }
        self.start_endpoint().await;
        Ok(())
    }

    /// Binds the endpoint and starts the accept loop. `false` when it did
    /// not start; the state then says why.
    async fn start_endpoint(self: &Arc<Self>) -> bool {
        let (device, own_relay) = {
            let st = self.lock();
            (st.device.clone(), st.settings.own_relay.clone())
        };
        let Some(device) = device else {
            self.set_remote(RemoteState::Failed {
                reason: Reason::KeyUnreadable,
            });
            return false;
        };
        let own_relay = match own_relay.as_deref().map(str::parse::<RelayUrl>) {
            Some(Ok(url)) => Some(url),
            Some(Err(_)) => {
                self.set_remote(RemoteState::Failed {
                    reason: Reason::NoRelay,
                });
                return false;
            }
            None => None,
        };
        let key = SecretKey::from_bytes(device.secret_bytes());
        let endpoint = match endpoint::bind(&self.net, own_relay.as_ref(), key).await {
            Ok(endpoint) => endpoint,
            Err(error) => {
                tracing::warn!(%error, "the endpoint of remote access did not start");
                self.set_remote(RemoteState::Failed {
                    reason: Reason::EndpointFailed,
                });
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
            if self.stopped.load(Ordering::SeqCst) {
                Some(running)
            } else {
                st.running = Some(running);
                st.remote = RemoteState::On;
                None
            }
        };
        if let Some(running) = refused {
            running.close(CloseCode::Stopping, Vec::new()).await;
            return false;
        }
        tracing::info!("remote access is on");
        self.emit();
        true
    }

    /// Takes the endpoint and each phone connection, and closes them with
    /// `code`.
    async fn shut(&self, code: CloseCode) {
        let (running, live) = {
            let mut st = self.lock();
            let live: Vec<Connection> = st.live.drain().map(|(_, live)| live.connection).collect();
            (st.running.take(), live)
        };
        match running {
            Some(running) => running.close(code, live).await,
            None => {
                for connection in &live {
                    close(connection, code, b"");
                }
            }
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

    async fn turn_off(self: &Arc<Self>, by: OffBy) -> Result<(), CommandError> {
        let _op = self.op.lock().await;
        let write = {
            let mut st = self.lock();
            if let Some(window) = st.pairing.as_mut() {
                window.end(PairingStep::Ended {
                    reason: Reason::NoCode,
                });
            }
            st.remote = RemoteState::Off;
            st.known == Known::Checked && st.settings.on
        };
        self.pairing_changed();
        self.shut(CloseCode::RemoteOff).await;
        match by {
            OffBy::User => tracing::info!("the user turned off remote access"),
            OffBy::Phone => tracing::info!("a phone turned off remote access"),
        }
        let result = if write {
            let mut next = self.lock().settings.clone();
            next.on = false;
            next.start_at_login = false;
            self.write(next).await
        } else {
            Ok(())
        };
        self.emit();
        result
    }

    async fn reset(self: &Arc<Self>) -> Result<(), CommandError> {
        let _op = self.op.lock().await;
        let (dir, store) = self.dir_and_store()?;
        if self.ask(|os| os.ask_reset()).await != Answer::Allow {
            return Ok(());
        }
        self.lock().pairing = None;
        self.pairing_changed();
        self.shut(CloseCode::RemoteOff).await;
        let result = tokio::task::spawn_blocking(move || {
            identity::forget_keys(store.as_ref())?;
            settings::delete_files(&dir).map_err(|error| {
                tracing::warn!(%error, "the files of remote access were not deleted");
                Reason::EndpointFailed
            })
        })
        .await
        .unwrap_or(Err(Reason::KeyStoreFailed));
        {
            let mut st = self.lock();
            match &result {
                Ok(()) => {
                    st.settings = Settings::new();
                    st.known = Known::NoFile;
                    st.file_key = None;
                    st.device = None;
                    st.seen.clear();
                    st.remote = RemoteState::Off;
                }
                Err(reason) => {
                    st.remote = RemoteState::Failed {
                        reason: reason.clone(),
                    }
                }
            }
        }
        tracing::info!(done = result.is_ok(), "the user reset remote access");
        self.emit();
        Ok(())
    }

    async fn set_start_at_login(self: &Arc<Self>, on: bool) -> Result<(), CommandError> {
        if on && self.lock().remote != RemoteState::On {
            return Err(CommandError::new(
                ErrorKind::Conflict,
                "Start at login works only while remote access is on.",
            ));
        }
        self.edit_settings(|settings| {
            settings.start_at_login = on;
            Ok(())
        })
        .await
    }

    async fn set_own_relay(self: &Arc<Self>, url: Option<String>) -> Result<(), CommandError> {
        let url = match url
            .map(|url| url.trim().to_owned())
            .filter(|url| !url.is_empty())
        {
            Some(url) => Some(check_relay_url(&url)?),
            None => None,
        };
        let changed = self.lock().settings.own_relay != url;
        self.edit_settings(move |settings| {
            settings.own_relay = url;
            Ok(())
        })
        .await?;
        // A new relay needs a new endpoint.
        if changed && self.lock().remote == RemoteState::On {
            let _op = self.op.lock().await;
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
    /// key store (section 9.2). The caller holds `op`. On a failure the
    /// file and the settings in memory stay as they were.
    async fn write(self: &Arc<Self>, mut next: Settings) -> Result<(), CommandError> {
        let (dir, store) = self.dir_and_store()?;
        let Some(key) = self.lock().file_key.clone() else {
            return Err(CommandError::new(
                ErrorKind::Conflict,
                "Remote access has no key yet. Turn it on first.",
            ));
        };
        let counter = key.counter.saturating_add(1);
        next.counter = counter;
        let to_write = next.clone();
        let result = tokio::task::spawn_blocking(move || {
            let bytes = settings::signed_bytes(&to_write, &key)?;
            settings::write_file(&dir, &bytes)?;
            Ok::<_, String>(identity::write_counter(store.as_ref(), &key, counter).ok())
        })
        .await
        .map_err(|error| error.to_string())
        .and_then(|result| result);
        match result {
            Ok(new_key) => {
                let mut st = self.lock();
                st.settings = next;
                st.known = Known::Checked;
                if let Some(new_key) = new_key {
                    st.file_key = Some(new_key);
                }
                Ok(())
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

    /// Removes each phone for which `select` is true; with `exactly_one`,
    /// the selection must hold one phone. Writes the file, then closes the
    /// connection of each removed phone with `NotPaired` (section 8.4).
    async fn remove_phones(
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
        self.write(next).await?;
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
            tracing::info!(phone = %short_of(&entry.key), "a phone was removed");
        }
        self.emit();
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

    /// Writes a new phone after "Allow" (section 8.1, step 6). A phone of
    /// the list replaces its old entry (section 8.3). It stays "not
    /// confirmed" until its first connection.
    pub(crate) async fn add_phone(
        self: &Arc<Self>,
        device: &[u8; 32],
        name: &str,
    ) -> Result<(), Reason> {
        let _op = self.op.lock().await;
        if self.lock().known != Known::Checked {
            return Err(Reason::SettingsChanged);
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
                .remove_phones(|entry| entry.key == key && !entry.confirmed, false)
                .await;
        });
    }

    fn is_listed(&self, key: &PublicKey) -> bool {
        let hex = aichatrooms_remote::hex::encode(key.as_bytes());
        let st = self.lock();
        st.remote == RemoteState::On && st.settings.phones.iter().any(|entry| entry.key == hex)
    }

    fn claim_request_id(&self, id: &str) -> bool {
        if !aichatrooms_remote::wire::is_request_id(id) {
            return false;
        }
        let mut ids = self
            .request_ids
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if ids.len() >= REQUEST_IDS_MAX || ids.contains(id) {
            return false;
        }
        ids.insert(id.to_owned());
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
            let Some(slot) = slot.into_key(&key) else {
                tracing::debug!(key = %key.fmt_short(), "a phone has no free slot");
                // Section 7.3 has no code for "no free slot", and the phone
                // stops on each code of `CloseCode` but `Stopping`, whose
                // text is wrong here. A code that the phone does not know is
                // a normal close: the phone tries again by its usual rule.
                connection.close(NO_FREE_SLOT, b"");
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
        // A revoke can come during the handshake: check the list again.
        if !self.is_listed(&key) {
            close(&connection, CloseCode::NotPaired, b"");
            return;
        }
        let id = self.next_connection.fetch_add(1, Ordering::SeqCst);
        let bytes = *key.as_bytes();
        let older = self.lock().live.insert(
            bytes,
            Live {
                id,
                connection: connection.clone(),
            },
        );
        if let Some(older) = older {
            close(&older.connection, CloseCode::Replaced, b"");
        }
        self.touch_seen(&bytes);
        // The handshake proved the device key: the entry is confirmed before
        // the Welcome (section 8.3).
        self.confirm(&bytes).await;
        self.emit();
        let welcome = FromComputer::Welcome {
            protocol: in_use,
            app_version: self.app_version.clone(),
            computer_name: self.computer_name.clone(),
            boot_id: self.boot_id.clone(),
        };
        if write_frame(&mut send, &welcome, CONTROL_FRAME_MAX)
            .await
            .is_ok()
        {
            self.control_loop(&connection, &key, &mut send, &mut recv)
                .await;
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
    /// the notification and the log line of section 9.7.
    async fn confirm(self: &Arc<Self>, key: &[u8; 32]) {
        let hex = aichatrooms_remote::hex::encode(key);
        let _op = self.op.lock().await;
        let mut next = self.lock().settings.clone();
        let Some(entry) = next
            .phones
            .iter_mut()
            .find(|entry| entry.key == hex && !entry.confirmed)
        else {
            return;
        };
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
    }

    async fn control_loop(
        self: &Arc<Self>,
        connection: &Connection,
        key: &PublicKey,
        send: &mut SendStream,
        recv: &mut RecvStream,
    ) {
        loop {
            let frame = tokio::select! {
                frame = read_frame::<FromPhone, _>(recv, CONTROL_FRAME_MAX) => frame,
                _ = connection.closed() => return,
            };
            match frame {
                Ok(FromPhone::Hello { .. }) => {
                    close(connection, CloseCode::BadFrame, b"");
                    return;
                }
                // The bridge (issue 2.1) reads these.
                Ok(FromPhone::Interest { .. } | FromPhone::Ack { .. }) => {}
                Ok(FromPhone::Unpair) => {
                    let hex = aichatrooms_remote::hex::encode(key.as_bytes());
                    // Take the live entry first, so that the removal does
                    // not close the connection before the answer.
                    self.lock().live.remove(key.as_bytes());
                    let _ = self.remove_phones(|entry| entry.key == hex, false).await;
                    let _ = write_frame(send, &FromComputer::Unpaired, CONTROL_FRAME_MAX).await;
                    let _ = send.finish();
                    let _ =
                        tokio::time::timeout(pairing::LAST_FRAME_WAIT, connection.closed()).await;
                    close(connection, CloseCode::NotPaired, b"");
                    return;
                }
                Ok(FromPhone::RemovePhone {
                    phone,
                    confirmation,
                }) => {
                    if confirmation.confirms_remove_phone(&phone)
                        && self.claim_request_id(&confirmation.request_id)
                    {
                        let phone = phone.to_ascii_lowercase();
                        let removed = self
                            .remove_phones(|entry| short_of(&entry.key) == phone, true)
                            .await;
                        if removed.is_err() {
                            tracing::info!(
                                "a phone asked to remove a phone that is not one phone of the list"
                            );
                        }
                    } else {
                        tracing::info!("a phone sent a removal with no valid confirmation");
                    }
                }
                Ok(FromPhone::TurnOff { confirmation }) => {
                    if confirmation.confirms_turn_off()
                        && self.claim_request_id(&confirmation.request_id)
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
    }

    #[test]
    fn an_own_relay_must_be_https_with_a_host() {
        assert!(check_relay_url("https://relay.example.org/").is_ok());
        assert!(check_relay_url("http://relay.example.org/").is_err());
        assert!(check_relay_url("relay").is_err());
    }
}
