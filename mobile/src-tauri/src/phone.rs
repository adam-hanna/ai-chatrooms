//! The phone: the lock, the key, the list of computers, the link to the open
//! computer, `remote_call` and the events to the webview
//! (`docs/design-phone.md`, sections 6, 8, 12, 16 and 17).
//!
//! [`Phone`] has no Tauri type. `app.rs` gives it the parts of a phone (the
//! biometric plugin, the notification plugin, the webview, the endpoint on
//! `iroh`), and a test gives it fakes: a [`crate::standin`] computer in
//! memory, a scripted device, and a recording webview and notifier.
//!
//! The rules that only this file keeps:
//!
//! - While the app is locked, each command but the unlock and "Start again on
//!   this phone" is refused before it leaves the phone, and no event of the
//!   computer and no notice goes to the webview. One lock (`gate`) covers the
//!   lock state and each emit of content, so that nothing passes after the
//!   lock. Each command that gives data of the computer back checks the lock
//!   again after its last wait, under `gate` ([`Phone::release`]): an answer
//!   that comes after the lock (or after "Start again on this phone") is
//!   dropped, and the unlock sends a `core://resync` that reads it again.
//! - After the start, the status of the phone ("has a screen lock?") decides
//!   nothing: it can be stale (the iOS plugin reads it once). Each return
//!   after the time away locks when the lock setting is on, and each risky
//!   action shows the prompt, which asks the OS fresh each time. Only the
//!   fresh answer "no screen lock" of a prompt unlocks with no proof, at that
//!   moment. The status is a hint for the text of the UI (it fails closed).
//! - "Start again on this phone" changes the epoch. Each task that waits
//!   (a pairing, a connection, a change, a removal) checks the epoch under
//!   `gate` or the state lock before it writes the list or the settings, opens
//!   a connection or gives a result, and drops its work when Start again
//!   ran.
//! - A command that a phone cannot call (`surface::phone_may_call`) and a
//!   risky call with no proof (`surface::needs_proof`) never leave the phone.
//!   The phone Rust writes the text of the prompt ([`crate::proof`]) and makes
//!   the `Confirmation` only after [`Proof::Given`].
//! - One `core://resync` after each `Welcome` and after each unlock. A gap in
//!   `seq` is normal (one counter serves each connection of the computer):
//!   only a `core://resync` means a loss.
//! - The phone writes to its disk only its settings, its list of computers
//!   and, in a debug build, its key file: never a room, a message or a
//!   transcript (R2).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use aichatrooms_remote::client::{
    self, BoxFuture, CallError, CallRequest, Challenged, Clock, Link, LinkConfig, LinkEvent,
    Network, PairError,
};
use aichatrooms_remote::identity::{self, DeviceKey, IdentityError, KeyStore, StoreFault};
use aichatrooms_remote::paired::{self, ComputerEntry, PairedList};
use aichatrooms_remote::view::{LinkState, Reason};
use aichatrooms_remote::wire::{self, Confirmation, Push};
use aichatrooms_remote::{pairing, surface};
use serde::Serialize;
use serde_json::Value;
use tokio::task::JoinHandle;

use crate::device::{Device, DeviceLock, NO_DEVICE_LOCK, Proof};
use crate::lock::{self, Lock};
use crate::notices::{self, Notice, Notifier};
use crate::plog::LogBuffer;
use crate::proof::{self, Reads};
use crate::returns::{self, Back, System};
use crate::scan::{Limits, ScanHost, ScanState, Scanner};
use crate::settings::{Patch, PhoneSettings, SettingsFile};
use crate::ui::{self, Ui};

/// The error of a command, in the form of `CommandError` of the desktop, so
/// that the UI reads it as it reads an error of the core.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PhoneError {
    pub kind: String,
    pub message: String,
}

impl PhoneError {
    pub fn new(kind: &str, message: impl Into<String>) -> Self {
        Self {
            kind: kind.to_owned(),
            message: message.into(),
        }
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new("invalid", message)
    }

    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::new("unavailable", message)
    }

    pub fn io(message: impl Into<String>) -> Self {
        Self::new("io", message)
    }

    /// The app is locked.
    pub fn locked() -> Self {
        Self::unavailable(lock::LOCKED)
    }
}

impl From<CallError> for PhoneError {
    fn from(error: CallError) -> Self {
        Self::new(error.kind(), error.message())
    }
}

/// The sentence when the user did not give the proof.
pub const NOT_CONFIRMED: &str = "You did not confirm, so nothing was sent.";

/// The sentence when the prompt of the OS could not show.
pub const PROMPT_FAILED: &str = "The phone could not ask for your confirmation. Try again.";

/// The time limit of a step of the start that asks the OS (the lock state).
pub const START_STEP_LIMIT: std::time::Duration = std::time::Duration::from_secs(10);

/// The time limit of the read of the key at the start.
pub const KEY_LIMIT: std::time::Duration = std::time::Duration::from_secs(60);

/// The sentence of a change whose answer came after the lock: it was sent,
/// and the phone drops its answer.
pub const LOCKED_AFTER_CHANGE: &str =
    "The app locked before the answer came. The action was sent; unlock the app to see the result.";

/// The kind of the error [`LOCKED_AFTER_CHANGE`]. The UI treats the change
/// as sent and offers no "try again": a retry would make a second change.
pub const SENT_WHILE_LOCKED: &str = "sent_while_locked";

/// The kind of the error of a command whose work "Start again on this phone"
/// dropped.
pub const STARTED_AGAIN: &str = "started_again";

/// The sentence of [`STARTED_AGAIN`].
pub const STARTED_AGAIN_TEXT: &str = "Start again on this phone ran while this waited, so the phone dropped it. A change may have been done at the computer.";

/// How long "Start again" waits for a pairing in flight to end.
pub const PAIR_END_LIMIT: std::time::Duration = std::time::Duration::from_secs(2);

/// The kind of the answer of a pairing that "Back" stopped.
pub const PAIRING_STOPPED: &str = "pairing_stopped";

/// The sentence of [`PAIRING_STOPPED`].
pub const PAIRING_STOPPED_TEXT: &str = "You stopped the pairing, so this phone did not save the computer. If the computer lists this phone, remove it there.";

/// This build can read a pairing QR code with the camera (`phone_scan`).
/// Android and iOS (`src/camera.rs`); a computer has no camera plugin.
pub const CAN_SCAN: bool = cfg!(any(target_os = "android", target_os = "ios"));

/// The folder in the data folder where a pairing in flight writes its
/// computer, before the phone moves it into the list ([`Phone::pair_finish`]).
pub const PAIRING_DIR: &str = "pairing";

/// The time limit of the removal of the notifications in "Start again".
pub const REMOVE_NOTICES_LIMIT: std::time::Duration = std::time::Duration::from_secs(5);

/// The sentence of "Remove another phone" for a text that is not a short
/// key.
pub const NOT_A_SHORT_KEY: &str = "The short key of a phone has 8 characters: 0 to 9 and a to f.";

/// The sentence when the open computer changed during the prompt.
pub const COMPUTER_CHANGED: &str =
    "The open computer changed while the phone asked you. Nothing was sent.";

/// The text of the prompt to turn the app lock off.
pub const LOCK_OFF_PROMPT: &str = "Turn off the app lock of AI Chatrooms";

/// The network of the phone, made from its device key.
pub trait NetworkMaker: Send + Sync {
    /// The network of the device key `key`.
    fn make<'a>(&'a self, key: &'a DeviceKey) -> BoxFuture<'a, Result<Arc<dyn Network>, String>>;
}

/// The parts of a phone.
pub struct Parts {
    /// The data folder of the app.
    pub data_dir: PathBuf,
    pub keys: Arc<dyn KeyStore>,
    pub device: Arc<dyn Device>,
    pub notifier: Arc<dyn Notifier>,
    pub ui: Arc<dyn Ui>,
    pub networks: Arc<dyn NetworkMaker>,
    pub clock: Arc<dyn Clock>,
    /// The version of the phone app.
    pub app_version: String,
    pub log: LogBuffer,
    /// Only the mock computer of a debug build: the app starts unlocked,
    /// because nobody can answer a prompt in the build check of CI.
    pub start_unlocked: bool,
}

/// One computer of the list, for the screen "Computers".
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ComputerView {
    /// The key of the computer, in hex: the ID for the commands.
    pub key: String,
    /// The name that the phone shows.
    pub called: String,
    pub computer_name: Option<String>,
    pub name: Option<String>,
    pub short_key: String,
    pub paired_at: i64,
    pub last_seen: Option<i64>,
    pub open: bool,
}

fn computer_view(entry: &ComputerEntry, open: Option<&str>) -> ComputerView {
    ComputerView {
        key: entry.key.clone(),
        called: entry.called(),
        computer_name: entry.computer_name.clone(),
        name: entry.name.clone(),
        short_key: entry
            .key_bytes()
            .map(|key| pairing::short_key(&key))
            .unwrap_or_default(),
        paired_at: entry.paired_at,
        last_seen: entry.last_seen,
        open: open == Some(entry.key.as_str()),
    }
}

/// The six digits of a pairing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingView {
    pub digits: String,
    pub computer_name: Option<String>,
}

/// The state of the phone for the UI. While the app is locked, it holds only
/// the lock: no computer name and no setting.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PhoneView {
    pub locked: bool,
    pub device_lock: DeviceLock,
    pub mock_computer: bool,
    /// This build can read a pairing QR code with the camera
    /// (`phone_scan`): Android and iOS. The UI shows the
    /// button of the camera only when it is `true` (phone issue 4.1).
    pub can_scan: bool,
    /// The short key of this phone (`pairing::short_key` of its device
    /// key): the 8 characters that the list of phones of a computer shows.
    /// `None` while locked or with no device key (phone issue 4.1).
    pub short_key: Option<String>,
    pub version: String,
    /// Why the phone has no key: then "Start again on this phone".
    pub key_problem: Option<String>,
    pub list_problem: Option<String>,
    pub settings_problem: Option<String>,
    pub computers: Vec<ComputerView>,
    pub open: Option<String>,
    pub link: Option<LinkState>,
    pub pairing: Option<PairingView>,
    pub settings: Option<PhoneSettings>,
    pub notice_limit: &'static str,
}

/// The answer of a removal of a computer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Removed {
    /// The computer said that it removed this phone. Else the user removes
    /// the phone at the computer too.
    pub told_the_computer: bool,
}

enum KeyState {
    Ready(Arc<dyn Network>),
    Problem(String),
}

struct Active {
    key: String,
    link: Arc<Link>,
    tasks: Vec<JoinHandle<()>>,
}

/// A pairing that waits for the answer of the computer.
struct Finishing {
    abort: tokio::task::AbortHandle,
    /// Set by "Back" or "Start again": the phone never moves its computer
    /// into the list, also when the task ends after the stop.
    stopped: Arc<AtomicBool>,
    /// Gives `true`, or closes, when the task ended.
    ended: tokio::sync::watch::Receiver<bool>,
}

#[derive(Default)]
struct Inner {
    key: Option<KeyState>,
    active: Option<Active>,
    pairing: Option<Challenged>,
    finishing: Option<Finishing>,
}

/// The room that the UI shows, as `phone_interest` says it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct OpenRoom {
    id: Option<String>,
    name: Option<String>,
}

/// The phone app without Tauri.
pub struct Phone {
    data_dir: PathBuf,
    keys: Arc<dyn KeyStore>,
    device: Arc<dyn Device>,
    notifier: Arc<dyn Notifier>,
    ui: Arc<dyn Ui>,
    networks: Arc<dyn NetworkMaker>,
    clock: Arc<dyn Clock>,
    app_version: String,
    log: LogBuffer,
    settings: SettingsFile,
    list: PairedList,
    lock: Lock,
    device_lock: Mutex<DeviceLock>,
    /// The lock state and each emit of content go under this lock.
    gate: Mutex<()>,
    inner: tokio::sync::Mutex<Inner>,
    open_room: Mutex<OpenRoom>,
    link_state: Mutex<Option<LinkState>>,
    /// How many times the app went to the background: a "back in front"
    /// that is older than the last "going away" changes nothing.
    away_count: AtomicU64,
    /// The number of the last pairing, for its own folder in
    /// [`PAIRING_DIR`].
    pairings: AtomicU64,
    /// Changes at "Start again on this phone": a command that started before
    /// it gives no result ([`Phone::release`]).
    epoch: Arc<AtomicU64>,
    /// The question about notifications was asked in this run.
    asked_notices: AtomicBool,
}

fn blocking_error(_: tokio::task::JoinError) -> PhoneError {
    PhoneError::new("internal", "A task of the phone stopped.")
}

fn identity_text(error: &IdentityError) -> String {
    match error {
        IdentityError::Unreadable { .. } => {
            "The key of this phone cannot be read, for example after a restore from a backup. Start again on this phone, then pair each computer again.".to_owned()
        }
        IdentityError::Store { error, .. } => match error.fault {
            StoreFault::Locked => "The key store of this phone is locked. Unlock the phone, then close the app and open it again.".to_owned(),
            StoreFault::Passing => "The key store of this phone did not answer. Close the app and open it again.".to_owned(),
            _ => "The key store of this phone cannot give the key of this app, for example after a restore from a backup or a change of the screen lock. Start again on this phone, then pair each computer again.".to_owned(),
        },
        IdentityError::Random(_) => "The random source of this phone failed. Try again.".to_owned(),
    }
}

/// The text of a key that "Start again on this phone" did not remove. It
/// removes the key first, so nothing else was removed then.
fn forget_text(error: &IdentityError) -> String {
    match error {
        IdentityError::Store {
            entry: identity::Entry::FileKey,
            ..
        } => "The key of this phone was removed, but the key of its files was not, and nothing else was removed. Start again on this phone once more.".to_owned(),
        IdentityError::Store { error, .. } if error.fault == StoreFault::Locked => {
            "The key store of this phone is locked, so nothing was removed. Unlock the phone, then try again.".to_owned()
        }
        _ => "The key store of this phone did not remove the key of this app, so nothing was removed. Close the app, open it again and try again.".to_owned(),
    }
}

impl Phone {
    /// Starts the phone: the settings, the lock, the key, and the link to
    /// the computer that was open last.
    pub async fn start(parts: Parts) -> Arc<Self> {
        let settings = SettingsFile::in_dir(&parts.data_dir);
        let loaded = settings.load();
        let device = parts.device.clone();
        // A step of the start that waits for the OS has its own time limit.
        // With no answer the lock state is not known, and the lock applies.
        let device_lock = tokio::time::timeout(
            START_STEP_LIMIT,
            tokio::task::spawn_blocking(move || device.lock_state()),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or(DeviceLock::Unknown);
        let locked =
            !parts.start_unlocked && lock::starts_locked(loaded.settings.lock, device_lock);
        let phone = Arc::new(Self {
            list: PairedList::in_dir(&parts.data_dir),
            data_dir: parts.data_dir,
            keys: parts.keys,
            device: parts.device,
            notifier: parts.notifier,
            ui: parts.ui,
            networks: parts.networks,
            clock: parts.clock,
            app_version: parts.app_version,
            log: parts.log,
            settings,
            lock: Lock::new(locked),
            device_lock: Mutex::new(device_lock),
            gate: Mutex::new(()),
            inner: tokio::sync::Mutex::new(Inner::default()),
            open_room: Mutex::new(OpenRoom::default()),
            link_state: Mutex::new(None),
            away_count: AtomicU64::new(0),
            pairings: AtomicU64::new(0),
            epoch: Arc::new(AtomicU64::new(0)),
            asked_notices: AtomicBool::new(false),
        });
        tracing::info!(locked, device_lock = ?device_lock, "phone: start");
        // A pairing that the end of the app stopped leaves its folder.
        if let Err(error) = remove_dir(&phone.data_dir.join(PAIRING_DIR)) {
            tracing::warn!(kind = %error.kind, "phone: the folder of an old pairing stays");
        }
        // Design 12: no screenshot of the app in the app switcher while the
        // app lock is on.
        phone.ui.hide_snapshots(loaded.settings.lock);
        if !locked {
            phone.ask_notices();
        }
        phone.load_key().await;
        let current = phone.list.read().ok().and_then(|file| {
            file.current
                .clone()
                .or_else(|| match file.computers.as_slice() {
                    [only] => Some(only.key.clone()),
                    _ => None,
                })
        });
        if let Some(key) = current
            && let Err(error) = phone.open(&key).await
        {
            tracing::info!(kind = %error.kind, "phone: the last computer did not open");
        }
        phone
    }

    async fn load_key(&self) {
        let keys = self.keys.clone();
        let read = tokio::task::spawn_blocking(move || identity::load_or_make_device_key(&*keys));
        // The key store can wait for the user. The task cannot be stopped; at
        // the limit the phone drops its result and says why.
        let loaded = match tokio::time::timeout(KEY_LIMIT, read).await {
            Ok(Ok(result)) => result.map_err(|error| identity_text(&error)),
            Ok(Err(_)) => Err("A task of the phone stopped.".to_owned()),
            Err(_) => Err(
                "The key store of this phone did not answer. Close the app and open it again."
                    .to_owned(),
            ),
        };
        let state = match loaded {
            Ok((key, made)) => {
                tracing::info!(made, "phone: the device key is ready");
                match self.networks.make(&key).await {
                    Ok(net) => KeyState::Ready(net),
                    Err(why) => {
                        tracing::warn!("phone: the endpoint did not start");
                        KeyState::Problem(format!("The network of the phone did not start: {why}"))
                    }
                }
            }
            Err(why) => {
                tracing::warn!("phone: no device key");
                KeyState::Problem(why)
            }
        };
        self.inner.lock().await.key = Some(state);
    }

    // -----------------------------------------------------------------------
    // The lock

    pub fn is_locked(&self) -> bool {
        self.lock.is_locked()
    }

    fn check(&self) -> Result<(), PhoneError> {
        self.lock.check().map_err(|_| PhoneError::locked())
    }

    /// [`Phone::check`], and the epoch for [`Phone::release`] and
    /// [`Phone::same_epoch`].
    fn ticket(&self) -> Result<u64, PhoneError> {
        self.check()?;
        Ok(self.epoch.load(Ordering::SeqCst))
    }

    /// Gives content to the webview, only while the app is not locked.
    /// `true` when it went.
    fn emit_content(&self, name: &str, payload: &Value) -> bool {
        let _held = self.gate.lock().unwrap_or_else(PoisonError::into_inner);
        if self.lock.is_locked() {
            return false;
        }
        self.ui.emit(name, payload);
        true
    }

    /// Gives a result of a command back only while the app is not locked
    /// and no "Start again" came after the command started (`since`, from
    /// [`Phone::ticket`]), under `gate`: the last lock check of each command
    /// that gives data of the computer (also an error that quotes it) to the
    /// webview. An answer that comes after the lock is dropped: no webview,
    /// no log, no disk.
    ///
    /// # Errors
    ///
    /// `locked` (the result is dropped), or the error of `result`.
    pub fn release<T>(
        &self,
        since: u64,
        result: Result<T, PhoneError>,
        locked: PhoneError,
    ) -> Result<T, PhoneError> {
        let _held = self.gate.lock().unwrap_or_else(PoisonError::into_inner);
        if self.lock.is_locked() {
            return Err(locked);
        }
        if self.epoch.load(Ordering::SeqCst) != since {
            return Err(started_again());
        }
        result
    }

    /// `true` while no "Start again" came after `since`. Call it under
    /// `gate` or the state lock, together with the write that it guards.
    fn same_epoch(&self, since: u64) -> bool {
        self.epoch.load(Ordering::SeqCst) == since
    }

    fn device_lock(&self) -> DeviceLock {
        *self
            .device_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Shows the prompt. The answer counts only for this prompt: no later
    /// decision uses it. It is also the hint of the view ("no screen lock"
    /// or "a lock is set"), which is fresher than the status.
    ///
    /// On iOS (and Android) the prompt of the OS takes the app out of the
    /// front, so a "going away" comes during the prompt. When the user gave
    /// the proof, the user is in the app: when exactly one "going away" came
    /// during the prompt and no return took it, the phone ends it here, so
    /// that the time of the prompt never counts as time away (no return
    /// event may come after a system sheet). After any other answer the
    /// time stays (it fails closed: the app can lock early).
    async fn ask(&self, text: String) -> Proof {
        let mark = self.away_count.load(Ordering::SeqCst);
        let device = self.device.clone();
        let proof = tokio::task::spawn_blocking(move || device.confirm(&text))
            .await
            .unwrap_or_else(|_| Proof::Failed("the prompt task stopped".to_owned()));
        let hint = match proof {
            Proof::Given => Some(DeviceLock::Set),
            Proof::NoDeviceLock => Some(DeviceLock::None),
            Proof::Refused | Proof::Failed(_) => None,
        };
        if let Some(hint) = hint {
            *self
                .device_lock
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = hint;
        }
        if proof == Proof::Given && self.prompt_returned(mark + 1) {
            self.say_interest().await;
        }
        proof
    }

    /// Reads a pairing QR code with the camera `scanner` of `state` (#613;
    /// design 8.1). The camera starts only when the app is unlocked and in
    /// front after the permission step, and a code that comes while the app
    /// is locked does not go to the webview.
    ///
    /// # Errors
    ///
    /// Locked, or the error of the scan.
    pub async fn scan_code(
        self: &Arc<Self>,
        state: &ScanState,
        scanner: &dyn Scanner,
        limits: Limits,
    ) -> Result<String, PhoneError> {
        self.scan_code_on(returns::THIS_SYSTEM, state, scanner, limits)
            .await
    }

    /// [`Phone::scan_code`] with the rules of `system` for the answer to the
    /// camera question ([`returns::answer_ends_time_away`]).
    ///
    /// # Errors
    ///
    /// Locked, or the error of the scan.
    pub async fn scan_code_on(
        self: &Arc<Self>,
        system: System,
        state: &ScanState,
        scanner: &dyn Scanner,
        limits: Limits,
    ) -> Result<String, PhoneError> {
        let since = self.ticket()?;
        let host = ScanAt {
            system,
            phone: self,
            mark: self.coming_back(),
            at_request: OnceLock::new(),
        };
        let result = state.scan(scanner, limits, &host).await;
        self.release(since, result, PhoneError::locked())
    }

    /// A sheet of the OS that the app opened got its answer: the camera
    /// question of a scan (#613), with the mark `mark` taken before the
    /// question. Call it only when the OS showed the question: the user can
    /// answer a question only while the app is in front (iOS: a tap;
    /// Android: the answer comes at the return to the app). The answer of
    /// the plugin can come before the return event (Android: `Resumed`;
    /// iOS: `Focused(true)` at "did become active", #646), and the camera
    /// starts at the answer. So when exactly one "going away"
    /// came since `mark` and no return took it, the answer applies the
    /// return rule of the lock ([`Phone::resumed_from`]): a time away of
    /// [`crate::lock::LOCK_AFTER`] or more locks, then the cover goes. The
    /// answer proves nothing about who holds the phone, so it never ends a
    /// time away with no check, as the proof of the app's own prompt does.
    /// `true` when the rule ran: then tell the computer
    /// ([`Phone::tell_interest`]).
    pub fn sheet_answered(&self, mark: u64) -> bool {
        self.returned_at(mark + 1).is_some()
    }

    /// The prompt with the proof ended, and the "going away" `mark` was the
    /// prompt itself: the app is in front again. `true` when this ended a
    /// time away.
    fn prompt_returned(&self, mark: u64) -> bool {
        let lock_on = self.settings.load().settings.lock;
        {
            let _held = self.gate.lock().unwrap_or_else(PoisonError::into_inner);
            if self.away_count.load(Ordering::SeqCst) != mark || !self.lock.prompt_returned() {
                return false;
            }
            self.ui
                .emit(ui::PHONE_COVER, &serde_json::json!({ "cover": false }));
        }
        self.ui.hide_snapshots(lock_on);
        true
    }

    /// Asks the OS one time in each run for the permission to show
    /// notifications, in a blocking task: the user is in the app now.
    fn ask_notices(&self) {
        if self.asked_notices.swap(true, Ordering::SeqCst) {
            return;
        }
        let notifier = self.notifier.clone();
        tokio::task::spawn_blocking(move || notifier.ask_permission());
    }

    /// Locks the app now.
    pub async fn lock_now(&self) {
        let locked = {
            let _held = self.gate.lock().unwrap_or_else(PoisonError::into_inner);
            let locked = self.lock.lock_now();
            if locked {
                self.ui.emit(ui::PHONE_LOCKED, &Value::Null);
            }
            locked
        };
        if locked {
            tracing::info!("phone: locked");
            self.forget_room();
            self.say_interest().await;
        }
    }

    /// Asks for the proof and unlocks. `true` when the app is unlocked.
    /// After an unlock the webview gets `phone://unlocked`, then one
    /// `core://resync`.
    pub async fn unlock(&self) -> bool {
        if !self.lock.is_locked() {
            return true;
        }
        let proof = self.ask(lock::UNLOCK_PROMPT.to_owned()).await;
        let unlocked = {
            let _held = self.gate.lock().unwrap_or_else(PoisonError::into_inner);
            let was_locked = self.lock.is_locked();
            let unlocked = self.lock.unlock_with(&proof);
            if unlocked && was_locked {
                self.ui.emit(ui::PHONE_UNLOCKED, &Value::Null);
                self.ui.emit(ui::CORE_RESYNC, &ui::resync_payload());
            }
            unlocked
        };
        tracing::info!(unlocked, "phone: unlock");
        if unlocked {
            self.ask_notices();
            self.say_interest().await;
        }
        unlocked
    }

    /// Now, on the wall clock and on the boot clock, for the time away of
    /// the lock.
    fn moment(&self) -> crate::lock::Moment {
        crate::lock::Moment {
            wall_ms: self.clock.now_ms(),
            boot_ms: self.clock.boot_ms(),
        }
    }

    /// The app goes to the background: the first step, with no wait. While
    /// the app lock is on, the UI gets `phone://cover` before anything else,
    /// so that the screenshot of the app switcher shows the cover (design
    /// 12). `app.rs` calls it on the thread of the window event.
    pub fn going_away(&self) {
        let lock_on = self.settings.load().settings.lock;
        let _held = self.gate.lock().unwrap_or_else(PoisonError::into_inner);
        self.away_count.fetch_add(1, Ordering::SeqCst);
        self.lock.suspended(self.moment());
        if lock_on {
            self.ui
                .emit(ui::PHONE_COVER, &serde_json::json!({ "cover": true }));
        }
    }

    /// The app went to the background: [`Phone::going_away`], then the
    /// interest "not in front".
    pub async fn suspended(&self) {
        self.going_away();
        self.tell_interest().await;
    }

    /// Tells the computer the room and if the app is in front.
    pub async fn tell_interest(&self) {
        self.say_interest().await;
    }

    /// The mark of a "back in front", taken on the thread of the window
    /// event, for [`Phone::resumed_from`].
    pub fn coming_back(&self) -> u64 {
        self.away_count.load(Ordering::SeqCst)
    }

    /// The app came to the front: [`Phone::coming_back`], then
    /// [`Phone::resumed_from`].
    pub async fn resumed(&self) {
        let mark = self.coming_back();
        self.resumed_from(mark).await;
    }

    /// The app came to the front at the mark `mark`: lock after 5 minutes
    /// away, and try the connection now. When the app went away again after
    /// `mark`, this call changes nothing: a late "cover off" never comes
    /// after a newer "cover on", and the time away stays for the next one.
    pub async fn resumed_from(&self, mark: u64) {
        if self.returned_at(mark).is_none() {
            return;
        }
        self.say_interest().await;
        if let Some(link) = self.link().await {
            link.poke();
        }
    }

    /// The window event `back` came at the mark `mark` (`app.rs`). On this
    /// system, see [`Phone::back_on`].
    pub async fn back_from(&self, mark: u64, back: Back) {
        self.back_on(returns::THIS_SYSTEM, mark, back).await;
    }

    /// The window event `back` came at the mark `mark` on `system`. When
    /// the event ends a time away there ([`returns::ends_time_away`]), this
    /// is [`Phone::resumed_from`]. Else it only locks when the open time away
    /// is at the limit: the time away stays open and the cover stays on
    /// (#646).
    pub async fn back_on(&self, system: System, mark: u64, back: Back) {
        if returns::ends_time_away(system, back) {
            self.resumed_from(mark).await;
        } else {
            self.not_active_yet();
        }
    }

    /// A return event that does not end the time away. It needs no mark: it
    /// ends nothing, and a lock at the limit is right also after a newer
    /// "going away", which keeps the earlier time.
    fn not_active_yet(&self) {
        let lock_on = self.settings.load().settings.lock;
        let locked = {
            let _held = self.gate.lock().unwrap_or_else(PoisonError::into_inner);
            let locked = self.lock.returning(self.moment(), lock_on);
            if locked {
                self.ui.emit(ui::PHONE_LOCKED, &Value::Null);
            }
            locked
        };
        if locked {
            tracing::info!("phone: locked after the time in the background");
            self.forget_room();
        }
    }

    /// The return rule of the lock, for a return at the mark `mark`: lock
    /// after [`crate::lock::LOCK_AFTER`] away, then the cover goes. `None`
    /// when the app went away again after `mark` (nothing changes), else
    /// `Some(true)` when this locked the app.
    fn returned_at(&self, mark: u64) -> Option<bool> {
        let lock_on = self.settings.load().settings.lock;
        // No status decides: it can be stale. With the lock on, the time away
        // locks, and the prompt of the unlock asks the OS fresh (a phone with
        // no screen lock answers "no screen lock" at once: one tap).
        let locked = {
            let _held = self.gate.lock().unwrap_or_else(PoisonError::into_inner);
            if self.away_count.load(Ordering::SeqCst) != mark {
                return None;
            }
            let locked = self.lock.resumed(self.moment(), lock_on);
            if locked {
                self.ui.emit(ui::PHONE_LOCKED, &Value::Null);
            }
            // After the lock screen, so that the cover never shows content.
            self.ui
                .emit(ui::PHONE_COVER, &serde_json::json!({ "cover": false }));
            locked
        };
        if locked {
            tracing::info!("phone: locked after the time in the background");
            self.forget_room();
        }
        // Again at each return: Android can make the window of the activity
        // again, with no flag.
        self.ui.hide_snapshots(lock_on);
        Some(locked)
    }

    /// Turns the app lock on, or off with the proof.
    ///
    /// # Errors
    ///
    /// Locked, no proof, or the settings were not written.
    pub async fn set_lock(&self, on: bool) -> Result<PhoneSettings, PhoneError> {
        let since = self.ticket()?;
        if !on {
            // Always the prompt: only its fresh answer decides.
            self.prove(LOCK_OFF_PROMPT.to_owned()).await?;
            self.check()?;
        }
        let settings = {
            let _held = self.gate.lock().unwrap_or_else(PoisonError::into_inner);
            if !self.same_epoch(since) {
                return Err(started_again());
            }
            self.settings.set_lock(on).map_err(PhoneError::io)?
        };
        self.ui.hide_snapshots(settings.lock);
        Ok(settings)
    }

    // -----------------------------------------------------------------------
    // The state and the settings

    /// The state for the UI.
    pub async fn view(&self) -> PhoneView {
        if self.lock.is_locked() {
            return self.locked_view();
        }
        let mut view = PhoneView {
            locked: false,
            ..self.locked_view()
        };
        let inner = self.inner.lock().await;
        view.key_problem = match &inner.key {
            Some(KeyState::Problem(why)) => Some(why.clone()),
            Some(KeyState::Ready(net)) => {
                view.short_key = Some(pairing::short_key(&net.device_key()));
                None
            }
            None => Some("The key of this phone is not ready yet.".to_owned()),
        };
        let open = inner.active.as_ref().map(|active| active.key.clone());
        view.pairing = inner.pairing.as_ref().map(|challenged| PairingView {
            digits: challenged.digits().to_owned(),
            computer_name: challenged.computer_name().map(str::to_owned),
        });
        drop(inner);
        match self.list.read() {
            Ok(file) => {
                view.computers = file
                    .computers
                    .iter()
                    .map(|entry| computer_view(entry, open.as_deref()))
                    .collect();
            }
            Err(error) => view.list_problem = Some(error.to_string()),
        }
        view.open = open;
        view.link = self
            .link_state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let loaded = self.settings.load();
        view.settings_problem = loaded.problem;
        view.settings = Some(loaded.settings);
        // The app can lock during the waits above: then only the lock.
        let _held = self.gate.lock().unwrap_or_else(PoisonError::into_inner);
        if self.lock.is_locked() {
            return self.locked_view();
        }
        view
    }

    /// Holds the state of the phone until the guard drops, so that a test
    /// can lock the app while [`Phone::view`] waits. Only a debug build.
    #[doc(hidden)]
    #[cfg(debug_assertions)]
    pub async fn hold_state_for_test(&self) -> impl Sized + Send + '_ {
        self.inner.lock().await
    }

    /// The view of a locked app: the lock only.
    fn locked_view(&self) -> PhoneView {
        PhoneView {
            locked: true,
            device_lock: self.device_lock(),
            mock_computer: crate::MOCK_COMPUTER,
            can_scan: CAN_SCAN,
            short_key: None,
            version: self.app_version.clone(),
            key_problem: None,
            list_problem: None,
            settings_problem: None,
            computers: Vec::new(),
            open: None,
            link: None,
            pairing: None,
            settings: None,
            notice_limit: notices::LIMIT,
        }
    }

    /// Applies a change of the settings of "This phone".
    ///
    /// # Errors
    ///
    /// Locked, or the settings were not written.
    pub fn apply_settings(&self, patch: &Patch) -> Result<PhoneSettings, PhoneError> {
        self.check()?;
        self.settings.apply(patch).map_err(PhoneError::io)
    }

    /// The lines of the log in memory.
    ///
    /// # Errors
    ///
    /// Locked.
    pub fn log_lines(&self) -> Result<Vec<String>, PhoneError> {
        self.check()?;
        Ok(self.log.lines())
    }

    // -----------------------------------------------------------------------
    // The link

    async fn link(&self) -> Option<Arc<Link>> {
        self.inner
            .lock()
            .await
            .active
            .as_ref()
            .map(|active| active.link.clone())
    }

    async fn network(&self) -> Result<Arc<dyn Network>, PhoneError> {
        match &self.inner.lock().await.key {
            Some(KeyState::Ready(net)) => Ok(net.clone()),
            Some(KeyState::Problem(why)) => Err(PhoneError::unavailable(why.clone())),
            None => Err(PhoneError::unavailable(
                "The key of this phone is not ready yet.",
            )),
        }
    }

    async fn stop_link(&self) {
        let active = self.inner.lock().await.active.take();
        if let Some(active) = active {
            for task in &active.tasks {
                task.abort();
            }
            active.link.stop().await;
        }
        *self
            .link_state
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// Opens the computer `key` of the list: the link dials it, and the
    /// events of the computer go to the webview.
    ///
    /// # Errors
    ///
    /// Locked (only from a command), not in the list, or no key.
    pub async fn open(self: &Arc<Self>, key: &str) -> Result<(), PhoneError> {
        let since = self.epoch.load(Ordering::SeqCst);
        self.open_at(key, since).await
    }

    /// [`Phone::open`] for a command that started at the epoch `since`: it
    /// opens nothing when "Start again" ran after it.
    async fn open_at(self: &Arc<Self>, key: &str, since: u64) -> Result<(), PhoneError> {
        let file = self
            .list
            .read()
            .map_err(|error| PhoneError::io(error.to_string()))?;
        let entry = file
            .computers
            .iter()
            .find(|entry| entry.key == key)
            .cloned()
            .ok_or_else(|| PhoneError::new("not_found", "This computer is not in the list."))?;
        let net = self.network().await?;
        self.stop_link().await;
        // The room of one computer never goes to another one: the UI says
        // its room again when the app shows (review of PR #626, round 2).
        self.forget_room();
        let config = LinkConfig::for_entry(&entry, &self.app_version)
            .map_err(|_| PhoneError::invalid("The key of this computer is not valid."))?;
        let (link, events) = Link::start(config, net, self.clock.clone());
        let link = Arc::new(link);
        let mut state = link.state();
        let watcher = {
            let phone = Arc::downgrade(self);
            tokio::spawn(async move {
                loop {
                    let now = state.borrow_and_update().clone();
                    let Some(phone) = phone.upgrade() else { return };
                    if !phone.same_epoch(since) {
                        return;
                    }
                    *phone
                        .link_state
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner) = Some(now.clone());
                    phone.emit_content(
                        ui::PHONE_LINK,
                        &serde_json::to_value(&now).unwrap_or(Value::Null),
                    );
                    drop(phone);
                    if state.changed().await.is_err() {
                        return;
                    }
                }
            })
        };
        let pump = tokio::spawn(pump(
            Arc::downgrade(self),
            link.clone(),
            key.to_owned(),
            since,
            events,
        ));
        let installed = {
            // "Start again" changes the epoch before it stops the link under
            // this lock: so either it sees this link and stops it, or this
            // sees the new epoch and installs nothing.
            let mut inner = self.inner.lock().await;
            if self.same_epoch(since) {
                inner.active = Some(Active {
                    key: key.to_owned(),
                    link: link.clone(),
                    tasks: vec![watcher, pump],
                });
                if let Err(error) = self.list.set_current(Some(key)) {
                    tracing::warn!(%error, "phone: the open computer was not saved");
                }
                None
            } else {
                Some(vec![watcher, pump])
            }
        };
        if let Some(tasks) = installed {
            for task in &tasks {
                task.abort();
            }
            link.stop().await;
            return Err(started_again());
        }
        self.say_interest().await;
        Ok(())
    }

    /// Opens a computer from a command of the UI.
    ///
    /// # Errors
    ///
    /// As [`Phone::open`], and locked.
    pub async fn open_from_ui(self: &Arc<Self>, key: &str) -> Result<(), PhoneError> {
        let since = self.ticket()?;
        self.open_at(key, since).await
    }

    /// Tries the connection now.
    ///
    /// # Errors
    ///
    /// Locked.
    pub async fn retry(&self) -> Result<(), PhoneError> {
        self.check()?;
        if let Some(link) = self.link().await {
            link.poke();
        }
        Ok(())
    }

    /// The OS says that the network changed. No content: it works locked.
    pub async fn network_changed(&self) {
        if let Some(link) = self.link().await {
            link.network_changed().await;
        }
    }

    /// The room that the UI shows (`room` is its ID, `room_name` its name for
    /// the rule "no notice for the open room").
    ///
    /// # Errors
    ///
    /// Locked.
    pub async fn interest(
        &self,
        room: Option<String>,
        room_name: Option<String>,
    ) -> Result<(), PhoneError> {
        self.check()?;
        *self
            .open_room
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = OpenRoom {
            id: room,
            name: room_name,
        };
        self.say_interest().await;
        Ok(())
    }

    /// A lock ends the interest in the room: the UI of the lock screen
    /// shows no room, and after the unlock the UI says its room again
    /// (phone issue 4.1, review of PR #626, P2-A).
    fn forget_room(&self) {
        *self
            .open_room
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = OpenRoom::default();
    }

    /// Tells the computer the room and if the app is in front and not
    /// locked: in the background or locked, no activity comes (section 6.3).
    async fn say_interest(&self) {
        let front = self.lock.is_front() && !self.lock.is_locked();
        let room = self
            .open_room
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .id
            .clone();
        if let Some(link) = self.link().await {
            link.interest(room, front).await;
        }
    }

    /// The ID and the name of the room that the UI shows, when the app is
    /// in front and not locked.
    fn open_room_in_front(&self) -> OpenRoom {
        if !self.lock.is_front() || self.lock.is_locked() {
            return OpenRoom::default();
        }
        self.open_room
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    // -----------------------------------------------------------------------
    // remote_call

    /// One command of the UI for the computer (design 6 and 16.1).
    ///
    /// # Errors
    ///
    /// A [`PhoneError`]. Locked, a command that a phone cannot call, a call
    /// over the limit and a risky call with no proof never leave the phone.
    pub async fn remote_call(&self, command: &str, args: Value) -> Result<Value, PhoneError> {
        let since = self.ticket()?;
        if !surface::phone_may_call(command) {
            return Err(CallError::DesktopOnly.into());
        }
        let args_len = serde_json::to_vec(&args).map_or(usize::MAX, |bytes| bytes.len());
        if args_len > wire::CALL_ARGS_MAX {
            return Err(CallError::TooLarge.into());
        }
        let mut request = CallRequest::new(command, args)?;
        let is_read =
            surface::command(command).is_some_and(|rule| rule.effect == surface::Effect::Read);
        // One link for the prompt and the call: a switch of the computer
        // during the prompt refuses the call.
        let link = self.link().await.ok_or(CallError::NotConnected)?;
        if request.needs_proof() {
            // No prompt of the OS for a call that the client would refuse at
            // once (design 12; review of PR #635, P3-a): the link has no
            // session in the short delay before the UI turns the controls off.
            refuse_when_not_connected(&link)?;
            let text =
                proof::prompt_text(command, request.args(), &LinkReads(link.clone())).await?;
            // No prompt with names of the computer over a locked app.
            self.check()?;
            self.prove(text).await?;
            request = request.confirmed_by_user();
            if !self.is_open_link(&link).await {
                return Err(PhoneError::unavailable(COMPUTER_CHANGED));
            }
        }
        // The app can lock while the prompt shows.
        self.check()?;
        let answer = link.call(request).await.map_err(PhoneError::from);
        // The app can lock while the answer comes: then it is dropped.
        let locked = if is_read {
            PhoneError::locked()
        } else {
            PhoneError::new(SENT_WHILE_LOCKED, LOCKED_AFTER_CHANGE)
        };
        self.release(since, answer, locked)
    }

    /// `link` is the link to the open computer now.
    async fn is_open_link(&self, link: &Arc<Link>) -> bool {
        self.inner
            .lock()
            .await
            .active
            .as_ref()
            .is_some_and(|active| Arc::ptr_eq(&active.link, link))
    }

    /// Asks for the proof with `text`.
    /// Always the prompt of the OS: no status decides (it can be stale), and
    /// only the fresh answer "no screen lock" refuses with no proof.
    async fn prove(&self, text: String) -> Result<(), PhoneError> {
        match self.ask(text).await {
            Proof::Given => Ok(()),
            Proof::NoDeviceLock => Err(PhoneError::invalid(NO_DEVICE_LOCK)),
            Proof::Refused => Err(PhoneError::invalid(NOT_CONFIRMED)),
            Proof::Failed(_) => Err(PhoneError::unavailable(PROMPT_FAILED)),
        }
    }

    /// The name of the open computer, for a prompt.
    async fn open_computer_name(&self) -> Option<String> {
        let key = self.inner.lock().await.active.as_ref()?.key.clone();
        let file = self.list.read().ok()?;
        file.computers
            .iter()
            .find(|entry| entry.key == key)
            .map(ComputerEntry::called)
    }

    /// "Remove another phone" (design 8.4), with the proof. The prompt names
    /// the phone by the short key that this call checks and sends: the
    /// webview gives no text of the prompt (design 16.1, issue 5.1).
    ///
    /// # Errors
    ///
    /// Locked, not a short key, no proof, or no connection.
    pub async fn remove_phone(&self, phone: &str) -> Result<(), PhoneError> {
        self.check()?;
        let phone = short_key_of(phone)?;
        let link = self.link().await.ok_or(CallError::NotConnected)?;
        refuse_when_not_connected(&link)?;
        let computer = self.open_computer_name().await.unwrap_or_default();
        self.check()?;
        self.prove(proof::remove_phone_text(&phone, &computer))
            .await?;
        self.check()?;
        if !self.is_open_link(&link).await {
            return Err(PhoneError::unavailable(COMPUTER_CHANGED));
        }
        let id = wire::new_request_id().map_err(|_| CallError::NoRandom)?;
        let confirmation = Confirmation::for_remove_phone(&id, &phone);
        Ok(link.remove_phone(&phone, confirmation).await?)
    }

    /// "Turn off remote access" (design 8.4), with the proof.
    ///
    /// # Errors
    ///
    /// Locked, no proof, or no connection.
    pub async fn turn_off(&self) -> Result<(), PhoneError> {
        self.check()?;
        let link = self.link().await.ok_or(CallError::NotConnected)?;
        refuse_when_not_connected(&link)?;
        let computer = self.open_computer_name().await.unwrap_or_default();
        self.check()?;
        self.prove(proof::turn_off_text(&computer)).await?;
        self.check()?;
        if !self.is_open_link(&link).await {
            return Err(PhoneError::unavailable(COMPUTER_CHANGED));
        }
        let id = wire::new_request_id().map_err(|_| CallError::NoRandom)?;
        Ok(link.turn_off(Confirmation::for_turn_off(&id)).await?)
    }

    // -----------------------------------------------------------------------
    // The list of computers

    /// The text of a pairing (from the camera or typed) until the six
    /// digits (design 8.1).
    ///
    /// # Errors
    ///
    /// Locked, no key, or the pairing failed.
    pub async fn pair_begin(&self, text: &str) -> Result<PairingView, PhoneError> {
        let since = self.ticket()?;
        let net = self.network().await?;
        let name = self.settings.load().settings.name;
        if let Some(old) = self.inner.lock().await.pairing.take() {
            old.cancel().await;
        }
        let challenged = client::begin_pairing(
            &*net,
            &*self.clock,
            &self.list,
            text.trim(),
            &name,
            &self.app_version,
        )
        .await
        .map_err(pair_error)?;
        let view = PairingView {
            digits: challenged.digits().to_owned(),
            computer_name: challenged.computer_name().map(str::to_owned),
        };
        self.inner.lock().await.pairing = Some(challenged);
        // The name of the computer goes to the webview only while unlocked.
        self.release(since, Ok(view), PhoneError::locked())
    }

    /// Waits for the answer at the computer, writes the computer to the list
    /// and opens it.
    ///
    /// # Errors
    ///
    /// Locked, no pairing, or the pairing failed.
    pub async fn pair_finish(self: &Arc<Self>) -> Result<ComputerView, PhoneError> {
        let since = self.ticket()?;
        let stopped = Arc::new(AtomicBool::new(false));
        // One hold of the state from the take of `pairing` until `finishing`
        // is stored, so that a "Back" always finds one of them (review of
        // PR #609, round 5, P3).
        let (task, staging_dir) = {
            let mut inner = self.inner.lock().await;
            let challenged = inner
                .pairing
                .take()
                .ok_or_else(|| PhoneError::invalid("No pairing is open."))?;
            // The client writes the computer into a list of its own folder,
            // not into the list of the phone: the phone moves it under `gate`
            // only when no "Start again" ran (V3-P2-1).
            let number = self.pairings.fetch_add(1, Ordering::SeqCst);
            let staging_dir = self.data_dir.join(PAIRING_DIR).join(number.to_string());
            remove_dir(&staging_dir)?;
            std::fs::create_dir_all(&staging_dir).map_err(|error| {
                PhoneError::io(format!("The pairing folder was not made: {}", error.kind()))
            })?;
            let staging = PairedList::in_dir(&staging_dir);
            let clock = self.clock.clone();
            let (ended_tx, ended) = tokio::sync::watch::channel(false);
            let task = tokio::spawn(async move {
                let result = challenged.finish(&staging, &*clock).await;
                let _ = ended_tx.send(true);
                result
            });
            if !self.same_epoch(since) {
                task.abort();
                return Err(started_again());
            }
            inner.finishing = Some(Finishing {
                abort: task.abort_handle(),
                stopped: stopped.clone(),
                ended,
            });
            (task, staging_dir)
        };
        let id = task.id();
        let joined = task.await;
        {
            // Only its own: a new pairing after "Start again" keeps its own.
            let mut inner = self.inner.lock().await;
            if inner
                .finishing
                .as_ref()
                .is_some_and(|finishing| finishing.abort.id() == id)
            {
                inner.finishing = None;
            }
        }
        let moved = {
            let _held = self.gate.lock().unwrap_or_else(PoisonError::into_inner);
            if !self.same_epoch(since) {
                Err(started_again())
            } else if stopped.load(Ordering::SeqCst) {
                Err(PhoneError::new(PAIRING_STOPPED, PAIRING_STOPPED_TEXT))
            } else {
                match joined {
                    Ok(Ok(entry)) => self
                        .list
                        .add(entry.clone())
                        .map(|()| entry)
                        .map_err(|error| PhoneError::io(error.to_string())),
                    Ok(Err(error)) => Err(pair_error(error)),
                    Err(_) => Err(PhoneError::new(PAIRING_STOPPED, PAIRING_STOPPED_TEXT)),
                }
            }
        };
        if let Err(error) = remove_dir(&staging_dir) {
            tracing::warn!(kind = %error.kind, "phone: the pairing folder stays");
        }
        // The folder of all pairings goes when it is empty (an error: a
        // pairing still uses it, or it is gone).
        let _ = std::fs::remove_dir(self.data_dir.join(PAIRING_DIR));
        let entry = moved?;
        self.emit_content(ui::PHONE_COMPUTERS, &Value::Null);
        self.open_at(&entry.key, since).await?;
        self.ask_notices();
        self.release(
            since,
            Ok(computer_view(&entry, Some(entry.key.as_str()))),
            PhoneError::locked(),
        )
    }

    /// Ends an open pairing ("Back"), also one that waits for the answer of
    /// the computer: its computer never goes into the list.
    pub async fn pair_cancel(&self) {
        let pairing = self.inner.lock().await.pairing.take();
        if let Some(pairing) = pairing {
            pairing.cancel().await;
        }
        self.stop_finishing().await;
    }

    /// Stops a pairing that waits for the answer of the computer, and waits
    /// up to [`PAIR_END_LIMIT`] for its end. Its result is dropped in any
    /// case (`pair_finish` checks the stop and the epoch under `gate` before
    /// it writes the list).
    async fn stop_finishing(&self) {
        let finishing = self.inner.lock().await.finishing.take();
        let Some(mut finishing) = finishing else {
            return;
        };
        finishing.stopped.store(true, Ordering::SeqCst);
        finishing.abort.abort();
        let ended = tokio::time::timeout(PAIR_END_LIMIT, async {
            while !*finishing.ended.borrow_and_update() {
                if finishing.ended.changed().await.is_err() {
                    break;
                }
            }
        })
        .await;
        if ended.is_err() {
            tracing::warn!("phone: a pairing did not end in time; its result is dropped");
        }
    }

    /// Removes a computer from the list. When it is the open computer and
    /// the phone is connected, the phone tells it first (design 8.4).
    ///
    /// # Errors
    ///
    /// Locked, or the list was not written.
    pub async fn remove_computer(&self, key: &str) -> Result<Removed, PhoneError> {
        let since = self.ticket()?;
        let open = self
            .inner
            .lock()
            .await
            .active
            .as_ref()
            .filter(|active| active.key == key)
            .map(|active| active.link.clone());
        let told = match open {
            Some(link) => {
                let told = link.unpair().await;
                self.stop_link().await;
                told
            }
            None => false,
        };
        {
            let _held = self.gate.lock().unwrap_or_else(PoisonError::into_inner);
            if !self.same_epoch(since) {
                return Err(started_again());
            }
            self.list
                .remove(key)
                .map_err(|error| PhoneError::io(error.to_string()))?;
        }
        self.emit_content(ui::PHONE_COMPUTERS, &Value::Null);
        Ok(Removed {
            told_the_computer: told,
        })
    }

    /// Gives a computer a name on this phone, or takes it away.
    ///
    /// # Errors
    ///
    /// Locked, or the list was not written.
    pub fn rename_computer(&self, key: &str, name: Option<&str>) -> Result<(), PhoneError> {
        self.check()?;
        let name = name.and_then(pairing::clean_name);
        let found = self
            .list
            .rename(key, name.as_deref())
            .map_err(|error| PhoneError::io(error.to_string()))?;
        if !found {
            return Err(PhoneError::new(
                "not_found",
                "This computer is not in the list.",
            ));
        }
        self.emit_content(ui::PHONE_COMPUTERS, &Value::Null);
        Ok(())
    }

    /// "Start again on this phone" (design 20.1): removes the key, the list
    /// and the settings of this phone, and makes a new key. The user pairs
    /// each computer again.
    ///
    /// It works also while the app is locked, so that no answer of the OS
    /// (a prompt that never shows, a key store that lost its key) leaves the
    /// app with no way out. It gives nothing of the computer: it only
    /// removes. The steps, in this order:
    ///
    /// 1. Drop each pending answer (the epoch of [`Phone::release`]), end
    ///    the pairing and stop the connection.
    /// 2. Remove the key (when it is not removed, stop here: nothing else is
    ///    removed), the list and the settings, and make a new key.
    /// 3. Load the page of the webview again, so that no state of the
    ///    computer from before stays on the screen, and remove the
    ///    notifications that the OS shows.
    /// 4. Only then unlock: nothing of before is left to protect.
    ///
    /// # Errors
    ///
    /// The key, the list or the settings were not removed.
    pub async fn start_again(&self) -> Result<(), PhoneError> {
        {
            let _held = self.gate.lock().unwrap_or_else(PoisonError::into_inner);
            self.epoch.fetch_add(1, Ordering::SeqCst);
        }
        // Also a pairing that waits for the computer (bounded wait).
        self.pair_cancel().await;
        self.stop_link().await;
        self.forget_room();
        let keys = self.keys.clone();
        tokio::task::spawn_blocking(move || identity::forget_keys(&*keys))
            .await
            .map_err(blocking_error)?
            .map_err(|error| PhoneError::io(forget_text(&error)))?;
        // The key is gone. When a file does not go now, the app stays locked,
        // and a second "Start again" completes the step (a missing key or
        // file is no error).
        let list = self.data_dir.join(paired::FILE);
        remove_file(&list).map_err(after_the_key)?;
        remove_file(&list.with_extension("json.new")).map_err(after_the_key)?;
        remove_dir(&self.data_dir.join(PAIRING_DIR)).map_err(after_the_key)?;
        self.settings
            .remove()
            .map_err(|why| after_the_key(PhoneError::io(why)))?;
        tracing::info!("phone: started again: a new key, an empty list, the default settings");
        self.load_key().await;
        self.ui.reload();
        let notifier = self.notifier.clone();
        let removed = tokio::time::timeout(
            REMOVE_NOTICES_LIMIT,
            tokio::task::spawn_blocking(move || notifier.remove_all()),
        )
        .await;
        if !matches!(removed, Ok(Ok(()))) {
            tracing::warn!("phone: the notifications of before did not go in time");
        }
        let unlocked = {
            let _held = self.gate.lock().unwrap_or_else(PoisonError::into_inner);
            let unlocked = self.lock.unlock_empty();
            if unlocked {
                self.ui.emit(ui::PHONE_UNLOCKED, &Value::Null);
                self.ui.emit(ui::CORE_RESYNC, &ui::resync_payload());
            }
            unlocked
        };
        if unlocked {
            tracing::info!("phone: unlocked after start again: nothing to protect");
        }
        self.ui.hide_snapshots(self.settings.load().settings.lock);
        self.emit_content(ui::PHONE_COMPUTERS, &Value::Null);
        Ok(())
    }

    // -----------------------------------------------------------------------
    // The events of the computer

    fn on_welcome(&self, key: &str, relay: Option<String>, restarted: bool, since: u64) {
        let now = self.clock.now_ms();
        {
            let _held = self.gate.lock().unwrap_or_else(PoisonError::into_inner);
            if !self.same_epoch(since) {
                return;
            }
            if let Err(error) = self.list.seen(key, now, relay) {
                tracing::warn!(%error, "phone: the time of the Welcome was not saved");
            }
        }
        if restarted {
            self.emit_content(ui::PHONE_RESTARTED, &Value::Null);
        }
        // One `core://resync` after each Welcome. While the app is locked it
        // does not go: the unlock sends one.
        self.emit_content(ui::CORE_RESYNC, &ui::resync_payload());
    }

    fn on_event(&self, name: &str, payload: &Value) {
        if !surface::phone_may_get(name) {
            tracing::warn!(
                event = name,
                "phone: the computer sent an event that a phone does not get"
            );
            return;
        }
        self.emit_content(name, payload);
    }

    fn on_notice(&self, notice: &Notice, since: u64) {
        let settings = self.settings.load().settings;
        let open = self.open_room_in_front();
        let decision = notices::decide(
            notice,
            &settings,
            notices::OpenRoom {
                id: open.id.as_deref(),
                name: open.name.as_deref(),
            },
        );
        if let Some(body) = decision.notification {
            // The plugin can block: never in the event pump. A notice of a
            // computer of before "Start again" does not show.
            let notifier = self.notifier.clone();
            let epoch = self.epoch.clone();
            tokio::task::spawn_blocking(move || {
                if epoch.load(Ordering::SeqCst) == since {
                    notifier.show(notices::TITLE, &body);
                }
            });
        }
        self.emit_content(
            ui::PHONE_NOTICE,
            &serde_json::to_value(notice).unwrap_or(Value::Null),
        );
    }

    async fn on_unpaired(&self, key: &str, since: u64) {
        {
            let _held = self.gate.lock().unwrap_or_else(PoisonError::into_inner);
            if !self.same_epoch(since) {
                return;
            }
            if let Err(error) = self.list.remove(key) {
                tracing::warn!(%error, "phone: the removed computer stays in the list");
            }
        }
        self.emit_content(ui::PHONE_COMPUTERS, &Value::Null);
    }
}

/// The app around the permission step of a scan that started at the mark
/// `mark` ([`Phone::scan_code`]).
struct ScanAt<'a> {
    system: System,
    phone: &'a Arc<Phone>,
    mark: u64,
    /// The mark when the request of the permission step returned.
    at_request: OnceLock<u64>,
}

impl ScanHost for ScanAt<'_> {
    /// Only when the OS showed the camera question (`asked`) does the
    /// answer apply the return rule of the lock ([`Phone::sheet_answered`]).
    /// With no question, a "going away" since `mark` is a real one: the
    /// answer changes nothing. The one "going away" must also have come
    /// before the request returned (#646): a "going away" after that point
    /// is not the question, so the answer then changes nothing either. On
    /// iOS the answer never ends a time away: only "did become active" does
    /// ([`returns::answer_ends_time_away`]), and the scan waits for it.
    fn answered(&self, asked: bool) {
        let alone = self.at_request.get() == Some(&(self.mark + 1));
        let ends = returns::answer_ends_time_away(self.system);
        if asked && ends && alone && self.phone.sheet_answered(self.mark) {
            let phone = self.phone.clone();
            tokio::spawn(async move { phone.tell_interest().await });
        }
    }

    fn request_returned(&self) {
        let _ = self.at_request.set(self.phone.coming_back());
    }

    fn waits_for_return(&self) -> bool {
        !returns::answer_ends_time_away(self.system)
    }

    /// The app is unlocked and in front.
    fn may_start(&self) -> bool {
        let _held = self
            .phone
            .gate
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        !self.phone.lock.is_locked() && self.phone.lock.is_front()
    }
}

/// The error of a command whose work "Start again" dropped.
fn started_again() -> PhoneError {
    PhoneError::new(STARTED_AGAIN, STARTED_AGAIN_TEXT)
}

/// An error of "Start again" after the key went.
fn after_the_key(error: PhoneError) -> PhoneError {
    PhoneError::io(format!(
        "The key of this phone was removed, but not all of its data: {} The app stays locked. Start again on this phone once more.",
        error.message
    ))
}

fn remove_dir(path: &Path) -> Result<(), PhoneError> {
    match std::fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(PhoneError::io(format!(
            "The pairing folder was not removed: {}.",
            error.kind()
        ))),
    }
}

fn remove_file(path: &Path) -> Result<(), PhoneError> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(PhoneError::io(format!(
            "The list of computers was not removed: {}.",
            error.kind()
        ))),
    }
}

fn pair_error(error: PairError) -> PhoneError {
    match error {
        PairError::Text(_) => PhoneError::invalid("This is not a pairing code of AI Chatrooms."),
        PairError::List(error) => PhoneError::io(error.to_string()),
        PairError::NotSaved(error) => PhoneError::io(format!(
            "The computer allowed this phone, but the phone did not save it: {error}. Pair again."
        )),
        PairError::Reason(reason) => PhoneError::new("unavailable", pair_reason_text(&reason)),
    }
}

/// The sentence for the reason of a pairing that did not end.
pub fn pair_reason_text(reason: &Reason) -> String {
    match reason {
        Reason::WrongCode => "The code was wrong. Make a new code at the computer.".to_owned(),
        Reason::CodeUsed => client::CODE_USED.to_owned(),
        Reason::NoCode => "The code ended. Make a new code at the computer.".to_owned(),
        Reason::Declined => "The computer did not allow this phone.".to_owned(),
        Reason::TooManyPhones => {
            "The computer has 8 phones. Remove one at the computer first.".to_owned()
        }
        Reason::Version { .. } => {
            "The phone app and the app on the computer need the same version.".to_owned()
        }
        Reason::Offline => "The phone has no network.".to_owned(),
        _ => "The computer does not answer. Try again.".to_owned(),
    }
}

/// The reads of a prompt text, through the open link.
struct LinkReads(Arc<Link>);

impl Reads for LinkReads {
    fn read<'a>(
        &'a self,
        command: &'a str,
        args: Value,
    ) -> BoxFuture<'a, Result<Value, PhoneError>> {
        Box::pin(async move {
            let request = CallRequest::new(command, args)?;
            Ok(self.0.call(request).await?)
        })
    }
}

/// Takes each event of the link, in order.
async fn pump(
    phone: std::sync::Weak<Phone>,
    link: Arc<Link>,
    key: String,
    since: u64,
    mut events: tokio::sync::mpsc::Receiver<LinkEvent>,
) {
    while let Some(event) = events.recv().await {
        let Some(phone) = phone.upgrade() else { return };
        // A link of before "Start again" gives nothing more.
        if !phone.same_epoch(since) {
            return;
        }
        match event {
            LinkEvent::Welcome { restarted, .. } => {
                phone.on_welcome(&key, link.relay(), restarted, since);
            }
            LinkEvent::Push(Push::Event { seq, name, payload }) => {
                phone.on_event(&name, &payload);
                // An event that the lock held back is also done: the unlock
                // sends a `core://resync`, and the credit of the computer
                // must not stop (section 6.3).
                link.ack(seq).await;
            }
            LinkEvent::Push(Push::Notice {
                seq,
                kind,
                room_id,
                room_name,
                member_name,
                count,
            }) => {
                phone.on_notice(
                    &Notice {
                        kind,
                        room_id,
                        room_name,
                        member_name,
                        count,
                    },
                    since,
                );
                link.ack(seq).await;
            }
            LinkEvent::Unpaired => {
                phone.on_unpaired(&key, since).await;
            }
        }
    }
}

/// The short key of another phone in `text` (design 10: 8 characters, 0 to
/// 9 and a to f, in any case), in small letters. It is the text of the
/// prompt and of the frame, so nothing else passes.
fn short_key_of(text: &str) -> Result<String, PhoneError> {
    let key = text.to_ascii_lowercase();
    if key.len() == 8 && key.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Ok(key)
    } else {
        Err(PhoneError::invalid(NOT_A_SHORT_KEY))
    }
}

/// Refuses with [`CallError::NotConnected`] while the link has no session,
/// before a prompt of the OS: the client would refuse the call after the
/// proof anyway (`Link::call` sends no change with no session).
fn refuse_when_not_connected(link: &Link) -> Result<(), PhoneError> {
    if matches!(*link.state().borrow(), LinkState::Connected { .. }) {
        Ok(())
    } else {
        Err(CallError::NotConnected.into())
    }
}
