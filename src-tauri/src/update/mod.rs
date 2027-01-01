//! The in-app updater (`docs/design-updater.md`; issue #485).
//!
//! - `mod.rs` (U5): [`UpdateService`], the state machine of section 7 and
//!   the schedule of section 5.1. No Tauri type: the app gives the real
//!   parts ([`ServiceParts`]), and the tests give fakes.
//! - `place.rs` (U3): the package type, the place of the app and the action.
//! - `source.rs` (U3): [`UpdateSource`] with `tauri-plugin-updater`. The only
//!   file that names the plugin, and thus the only code that sends a request.
//! - `record.rs` (U5): `update.json`, what the last install did.
//! - `signature.rs` (#604): the fact "this build has the ad-hoc signature"
//!   of section 9.2, from the code signature of the program.
//!
//! The types of the UI boundary are in `model/update.rs`, because the hub
//! answers `HubCommand::SetUpdateHold` with [`WorkingMember`]. This module
//! re-exports them.
//!
//! # The service
//!
//! The service is Tauri state of its own, next to `CoreState`: it works also
//! while the core stops and after it stopped. It starts after `core://ready`
//! ([`UpdateService::start`]). It holds the state of section 4.1 in memory;
//! each change sends `update://changed` with the full status (the `emit`
//! part), in the order of the changes.
//!
//! One step runs at a time (section 7). The state and the package are behind
//! one lock, and each step that waits (a check, a download, `Waiting`, the
//! install) runs in a task of its own. Each step has a number (`run`): a
//! cancel or the switch raises the number, aborts the task, and a late result
//! of the old step changes nothing. A step that panics removes the hold and
//! gives `Idle` with an error (after the stop of the core: a restart in the
//! old version).
//!
//! The hold on new work (section 7.1) has one owner: this service. It sets
//! `UpdateHold` before it sends "on" to the hub, and it clears it only after
//! the hub answered "off" with no error. A failed "off" is sent again until
//! it passes (review of PR #545): no path leaves the hold on without an
//! install. One lock orders the calls to the hub, so a late "off" never
//! comes after a new "on".

use std::fmt;
use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use tokio::task::AbortHandle;

use crate::clock::WallClock;
use crate::model::{UnixMillis, UpdateSettings};
use crate::state::UpdateHold;

// The modules of the later issues (section 16). They are public, because
// the integration tests see only public items.
pub mod place;
pub mod record;
pub mod signature;
pub mod source;

pub use crate::model::{
    ConfirmWhen, InstallResult, MAX_UPDATE_NOTES_CHARS, OpenPageReason, UpdateAction, UpdateCheck,
    UpdateOffer, UpdatePhase, UpdateStatus, UpdateSystem, WorkingMember,
};

/// The key of the updater in `plugins` of `tauri.conf.json` (section 3).
/// The build is configured when the key exists.
pub const UPDATER_CONFIG_KEY: &str = "updater";

/// The release page that `open_release_page` opens (section 4.2). A
/// constant: no URL comes from the UI or from `latest.json`.
pub const RELEASE_PAGE_URL: &str = "https://github.com/adam-hanna/ai-chatrooms/releases/latest";

/// The start of each endpoint that a release build accepts in
/// `AICHATROOMS_UPDATE_ENDPOINT` (section 3).
pub const RELEASE_ENDPOINT_PREFIX: &str = "https://github.com/adam-hanna/ai-chatrooms/releases/";

/// The variable of the update smoke test (section 12.3): a debug build with
/// `AICHATROOMS_UPDATE_NOW=1` downloads an offer and restarts with no click.
/// A release build ignores it (`lib.rs` reads it only in a debug build).
pub const UPDATE_NOW_VARIABLE: &str = "AICHATROOMS_UPDATE_NOW";

/// The longest wait for the stop of remote access before `Core::shutdown`
/// (section 7.2, step 3).
pub const REMOTE_STOP_LIMIT: Duration = Duration::from_millis(500);

/// The longest wait for the end of the watchdog (section 7.2, step 4).
pub const WATCHDOG_END_LIMIT: Duration = Duration::from_secs(3);

/// The texts of the refusals of the commands.
pub const NOT_CONFIGURED_TEXT: &str = "Updates are not set up in this build.";
pub const SWITCH_OFF_TEXT: &str = "The check for updates is off.";
pub const STARTING_TEXT: &str = "The app is starting. Try again in a moment.";
pub const BUSY_TEXT: &str = "Another update step runs. Wait until it ends.";
pub const NO_OFFER_TEXT: &str = "No update is available.";
pub const OPEN_PAGE_TEXT: &str = "The app cannot update itself here. Use the release page.";
pub const NOT_ASKED_TEXT: &str = "No downloaded update waits for an answer.";
pub const REMOTE_ON_TEXT: &str =
    "Remote access is on: the app restarts only when you click Restart now.";
pub const NOTHING_TO_CANCEL_TEXT: &str = "No update step can be canceled now.";
pub const SKIP_OTHER_TEXT: &str = "Only the version of the offer can be skipped.";
/// The error of a step that stopped with a panic.
pub const STEP_STOPPED_TEXT: &str = "The update stopped because of an error in the app.";
/// The error at the end of a download when the list of the agents that work
/// cannot be read (row 7; issue #585). The dialog shows it in the line of a
/// failed update, with "Try again".
pub const LIST_UNKNOWN_TEXT: &str = "The app could not read which agents work now.";
/// The count of failed reads of the list at the end of a download before
/// the step ends with [`LIST_UNKNOWN_TEXT`] (row 7; issue #585). The reads
/// are [`Timing::poll`] apart: about 10 s in the app.
pub const LIST_READ_TRIES: u32 = 5;

/// A newer version that [`UpdateSource::check`] found. Plain data: the
/// source keeps the object of the plugin itself, so that this module has no
/// Tauri type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    /// RFC 3339, from `latest.json`.
    pub date: Option<String>,
    /// The notes of `latest.json`, as the source got them. The service cuts
    /// them to [`MAX_UPDATE_NOTES_CHARS`].
    pub notes: Option<String>,
}

/// A downloaded package whose signature the source checked. The plugin
/// keeps the whole body in memory (section 4).
pub struct Package {
    bytes: Vec<u8>,
}

impl Package {
    /// A package with these bytes.
    pub fn new(bytes: Vec<u8>) -> Self {
        Self { bytes }
    }

    /// The size of the package in bytes.
    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    /// `true` for a package with no byte.
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    /// The bytes, for the install.
    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }
}

impl fmt::Debug for Package {
    /// The size only: a package is large binary data.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Package")
            .field("bytes", &self.bytes.len())
            .finish()
    }
}

/// The progress callback of a download: the bytes so far, and the total
/// when the server sends a length.
pub type ProgressFn = Box<dyn FnMut(u64, Option<u64>) + Send>;

/// A failed step of the updater. The text of each variant is for the log
/// and for `UpdateStatus.error`: it holds no key and no environment.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum UpdateError {
    /// The build has no public key (section 3).
    #[error("updates are not set up in this build")]
    NotConfigured,
    /// The switch "Check for updates" is off (section 5.2).
    #[error("the check for updates is off")]
    Off,
    /// The check failed: the network, the server, or a `latest.json` that is
    /// not valid.
    #[error("the check failed: {0}")]
    Check(String),
    /// The download failed or stopped.
    #[error("the download failed: {0}")]
    Download(String),
    /// The download passed its size limit.
    #[error("the download is larger than {limit} bytes")]
    TooLarge { limit: u64 },
    /// The signature of the package is not valid for the public key.
    #[error("the signature of the update is not valid: {0}")]
    Signature(String),
    /// The install failed. The files of the old version are still there.
    #[error("the install failed: {0}")]
    Install(String),
    /// macOS: the plugin could neither install the new app nor put the old
    /// one back (section 7.2). The app does not restart.
    #[error("the update failed, and the app could not be put back; the earlier app is at {path}")]
    PreviousAppNotRestored { path: String },
}

/// A failed stop of the core before the install (section 7.2, steps 3 and
/// 4). Each case means: no install, and a restart in the old version.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StopError {
    /// `Core::shutdown` did not end in its time limit.
    #[error("the core did not stop in time")]
    ShutdownLate,
    /// The watchdog did not end in its time limit.
    #[error("the watchdog did not stop in time")]
    WatchdogLate,
    /// Recorded child processes still live after the end of the watchdog.
    #[error("{count} child processes did not stop")]
    ChildrenAlive { count: usize },
    /// Another failure, with its text.
    #[error("{0}")]
    Other(String),
}

/// The plugin behind a trait, so that the tests need no network and no
/// install (section 4).
#[async_trait]
pub trait UpdateSource: Send + Sync {
    /// `None`: no newer version. At most 30 s (the timeout of the builder).
    async fn check(&self) -> Result<Option<Release>, UpdateError>;
    /// Downloads and checks the signature. The source sets `Update::timeout`
    /// to 30 minutes (the plugin sets none after `check`), counts the bytes
    /// in the progress callback, and stops the task at 500 MB. The plugin
    /// keeps the whole body in memory.
    async fn download(
        &self,
        release: &Release,
        progress: ProgressFn,
    ) -> Result<Package, UpdateError>;
    /// Replaces the app. It blocks. On Windows it does not return after a
    /// success.
    fn install(&self, release: &Release, package: Package) -> Result<(), UpdateError>;
}

/// Stops the core and starts the app again. The app gives the real one
/// (section 4).
#[async_trait]
pub trait AppLife: Send + Sync {
    /// Section 7.2, steps 3 and 4: stops remote access, runs
    /// `Core::shutdown`, ends the watchdog and checks that no recorded child
    /// lives.
    async fn stop_core(&self) -> Result<(), StopError>;
    /// Starts the app again by the rules of section 6.4.
    fn restart(&self);
}

/// The source of a build with no `plugins.updater`, or with no endpoint
/// (section 3): each call fails with [`UpdateError::NotConfigured`] and
/// sends no request.
#[derive(Debug, Clone, Copy, Default)]
pub struct NotConfiguredSource;

#[async_trait]
impl UpdateSource for NotConfiguredSource {
    async fn check(&self) -> Result<Option<Release>, UpdateError> {
        Err(UpdateError::NotConfigured)
    }

    async fn download(
        &self,
        _release: &Release,
        _progress: ProgressFn,
    ) -> Result<Package, UpdateError> {
        Err(UpdateError::NotConfigured)
    }

    fn install(&self, _release: &Release, _package: Package) -> Result<(), UpdateError> {
        Err(UpdateError::NotConfigured)
    }
}

/// The parts of the core that the service uses (U5). `Core` implements it
/// (`state.rs`); the tests give a fake. Only the store of the switch, the
/// hold of the hub and the data directory: the service never waits for the
/// supervisor.
#[async_trait]
pub trait UpdateCore: Send + Sync {
    /// The key `settings.updates` (section 5.2).
    async fn update_settings(&self) -> Result<UpdateSettings, String>;
    /// Writes the key `settings.updates`.
    async fn save_update_settings(&self, settings: &UpdateSettings) -> Result<(), String>;
    /// `HubCommand::SetUpdateHold` (section 7.1): the agents that still work.
    async fn set_update_hold(&self, on: bool) -> Result<Vec<WorkingMember>, HoldError>;
    /// The data directory, for `update.json` (section 7.4).
    fn data_dir(&self) -> Option<PathBuf>;
}

/// A failed call of the hold.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HoldError {
    /// The hub task stopped. Its hold ended with it: a new hub task starts
    /// with no hold.
    #[error("the hub stopped")]
    Stopped,
    /// The hub answered an error, for example a failed read. The flag of the
    /// hub changed also then.
    #[error("{0}")]
    Failed(String),
}

/// Remote access of the phone design (`docs/design-phone.md`, sections 4.1,
/// 7.3 and 9.1), as the updater sees it (section 7.6). The app gives the
/// handle `remote::RemoteAccess` that it manages as Tauri state (phone issue
/// 2.1, issue #604): the service never gets a stand-in.
#[async_trait]
pub trait RemoteAccess: Send + Sync {
    /// `true` when the state is `RemoteState::On` or `RemoteState::Starting`.
    fn is_on(&self) -> bool;
    /// Closes each phone connection with the close code `Stopping` and the
    /// reason "update", then stops remote access. The caller waits at most
    /// [`REMOTE_STOP_LIMIT`].
    async fn stop_for_update(&self);
}

/// Opens the release page in the browser. The app gives the opener plugin;
/// the tests give a stand-in that opens nothing.
pub trait OpenUrl: Send + Sync {
    /// Opens `url`. It can block.
    ///
    /// # Errors
    ///
    /// Returns the text of the failure.
    fn open(&self, url: &str) -> Result<(), String>;
}

/// The action of the place of the app (section 6) and the path that section
/// 9.2 shows: `place::action` of this app, or a fake. The service calls it
/// on a blocking thread.
pub type PlaceFn = Arc<dyn Fn() -> PlaceFacts + Send + Sync>;

/// What [`PlaceFn`] tells (issue U5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaceFacts {
    pub action: UpdateAction,
    /// The `.app` bundle on macOS, the file of `$APPIMAGE`, else the
    /// program. `None` when the system does not tell it.
    pub path: Option<String>,
}

impl PlaceFacts {
    /// The facts with no path.
    pub fn of(action: UpdateAction) -> Self {
        Self { action, path: None }
    }
}

/// `true` for the reasons whose text in section 9.2 shows the path.
fn shows_path(action: UpdateAction) -> bool {
    matches!(
        action,
        UpdateAction::OpenPage {
            reason: OpenPageReason::NoWriteAccess
                | OpenPageReason::SharedPlace
                | OpenPageReason::AppImageMissing
        }
    )
}

/// The fixed text of `UpdatePhase::Broken` (section 7.2).
pub const BROKEN_TEXT: &str = "The update failed, and the app could not be put back.";

/// Sends `update://changed` with the full status.
pub type EmitFn = Arc<dyn Fn(&UpdateStatus) + Send + Sync>;

/// The times of the service. The default holds the values of the design;
/// tests make them short.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timing {
    /// The first check after `core://ready` (section 5.1): 10 s.
    pub first_check: Duration,
    /// The time from one check to the next: 6 hours.
    pub interval: Duration,
    /// The schedule looks at the wall clock this often: 10 minutes.
    pub wake: Duration,
    /// `Waiting` asks the hub for the list this often: 2 s.
    pub poll: Duration,
    /// The second question after a first empty answer: about 2 s (review of
    /// PR #545).
    pub second_ask: Duration,
    /// The shortest time between two progress events: 250 ms (at most 4 in
    /// a second, section 4.2).
    pub progress_gap: Duration,
    /// The longest wait of a command for the end of the hold. The task that
    /// sends "off" goes on after it.
    pub hold_off_wait: Duration,
    /// The first pause before "off" is sent again. It doubles up to 5 s.
    pub hold_off_retry: Duration,
    /// The longest time that the app holds back an exit that it did not ask
    /// for while the install runs (section 7.2): 2 minutes.
    pub install_exit_limit: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            first_check: Duration::from_secs(10),
            interval: Duration::from_secs(6 * 60 * 60),
            wake: Duration::from_secs(10 * 60),
            poll: Duration::from_secs(2),
            second_ask: Duration::from_secs(2),
            progress_gap: Duration::from_millis(250),
            hold_off_wait: Duration::from_secs(5),
            hold_off_retry: Duration::from_millis(250),
            install_exit_limit: Duration::from_secs(120),
        }
    }
}

/// The parts of an [`UpdateService`].
pub struct ServiceParts {
    /// The version of the app that runs.
    pub current_version: String,
    /// `false`: no `plugins.updater`, or no endpoint (section 3). The
    /// service then never asks the source.
    pub configured: bool,
    pub source: Arc<dyn UpdateSource>,
    pub life: Arc<dyn AppLife>,
    pub remote: Arc<dyn RemoteAccess>,
    pub place: PlaceFn,
    pub opener: Arc<dyn OpenUrl>,
    /// The flag of the commands of section 7.1. The app manages the same
    /// value as Tauri state.
    pub hold: UpdateHold,
    /// The wall clock of the schedule and of the times of the status.
    pub clock: Arc<dyn WallClock>,
    pub emit: EmitFn,
    pub timing: Timing,
    /// `AICHATROOMS_UPDATE_NOW` of a debug build (section 12.3): an offer
    /// downloads, and a download restarts, with no click.
    pub update_now: bool,
    /// The fact "this build has the ad-hoc signature" for the row
    /// "`Confirm`, remote access on" of section 9.2
    /// ([`signature::ad_hoc_signature_of_this_app`]). `None`: not known.
    pub ad_hoc_signature: Option<bool>,
}

/// The refusal of a command of the service.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ServiceError {
    /// The updater cannot do it now: the build is not configured, the
    /// switch is off, or the core has not started. Kind `unavailable`.
    #[error("{0}")]
    Unavailable(String),
    /// The state does not permit it. Kind `invalid`.
    #[error("{0}")]
    Invalid(String),
    /// A store write or the opener failed. Kind `internal`.
    #[error("{0}")]
    Internal(String),
}

/// An offer, the action for it and the place of the app.
#[derive(Debug, Clone)]
struct Offered {
    release: Release,
    action: UpdateAction,
    path: Option<String>,
}

impl Offered {
    fn set_place(&mut self, facts: PlaceFacts) {
        self.action = facts.action;
        self.path = facts.path;
    }
}

/// The state behind the one lock.
struct State {
    auto_check: bool,
    skipped: Option<String>,
    last_check: Option<UpdateCheck>,
    offer: Option<Offered>,
    phase: UpdatePhase,
    /// The downloaded package, in `Confirm` and `Waiting`.
    package: Option<Package>,
    error: Option<String>,
    last_install: Option<InstallResult>,
    /// The number of the current step. A result of another step changes
    /// nothing.
    run: u64,
    /// The time of the last progress event.
    last_progress: Option<std::time::Instant>,
    /// A cancel turns the hold off. The phase changes to `Idle` after it
    /// (row 10), and no other command starts in that time.
    cancelling: bool,
    /// The start of the install step, for [`UpdateService::holds_exit`].
    installing_since: Option<std::time::Instant>,
}

struct Inner {
    version: String,
    configured: bool,
    source: Arc<dyn UpdateSource>,
    life: Arc<dyn AppLife>,
    remote: Arc<dyn RemoteAccess>,
    place: PlaceFn,
    opener: Arc<dyn OpenUrl>,
    hold: UpdateHold,
    clock: Arc<dyn WallClock>,
    emit: EmitFn,
    timing: Timing,
    update_now: bool,
    ad_hoc_signature: Option<bool>,
    state: Mutex<State>,
    /// Keeps the events in the order of the changes.
    emit_lock: Mutex<()>,
    /// One write of `settings.updates` at a time (review of PR #537).
    settings_lock: tokio::sync::Mutex<()>,
    core: Mutex<Option<Arc<dyn UpdateCore>>>,
    /// The hold that the service wants. `UpdateHold` changes only together
    /// with it, under this lock.
    want_hold: Mutex<bool>,
    /// One call of `SetUpdateHold` at a time, so that the hub gets "on" and
    /// "off" in the order of the service.
    hold_lock: tokio::sync::Mutex<()>,
    /// The task of the step that a cancel or the switch can stop.
    task: Mutex<Option<(u64, AbortHandle)>>,
    /// The schedule runs.
    scheduled: AtomicBool,
    /// The install step stopped the core: from now, a failure restarts the
    /// app.
    core_stopped: AtomicBool,
    /// The service asked for the exit of the app (a restart): the exit is
    /// not held back.
    exit_asked: AtomicBool,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn millis(duration: Duration) -> UnixMillis {
    UnixMillis::try_from(duration.as_millis()).unwrap_or(UnixMillis::MAX)
}

/// The notes of an offer, cut to [`MAX_UPDATE_NOTES_CHARS`] characters.
fn cut_notes(notes: Option<&str>) -> Option<String> {
    notes.map(|text| text.chars().take(MAX_UPDATE_NOTES_CHARS).collect())
}

/// The in-app updater (section 7): the state machine, the schedule and the
/// hold. Clones share one service.
#[derive(Clone)]
pub struct UpdateService {
    inner: Arc<Inner>,
}

impl fmt::Debug for UpdateService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UpdateService")
            .field("version", &self.inner.version)
            .field("configured", &self.inner.configured)
            .finish_non_exhaustive()
    }
}

/// What a confirm starts.
enum Next {
    Install(u64),
    Wait(u64),
    Nothing,
}

impl UpdateService {
    /// A service in `Idle`, with the switch off until [`Self::start`] reads
    /// it.
    pub fn new(parts: ServiceParts) -> Self {
        let inner = Inner {
            version: parts.current_version,
            configured: parts.configured,
            source: parts.source,
            life: parts.life,
            remote: parts.remote,
            place: parts.place,
            opener: parts.opener,
            hold: parts.hold,
            clock: parts.clock,
            emit: parts.emit,
            timing: parts.timing,
            update_now: parts.update_now,
            ad_hoc_signature: parts.ad_hoc_signature,
            state: Mutex::new(State {
                auto_check: UpdateSettings::OFF.auto_check,
                skipped: None,
                last_check: None,
                offer: None,
                phase: UpdatePhase::Idle,
                package: None,
                error: None,
                last_install: None,
                run: 0,
                last_progress: None,
                cancelling: false,
                installing_since: None,
            }),
            emit_lock: Mutex::new(()),
            settings_lock: tokio::sync::Mutex::new(()),
            core: Mutex::new(None),
            want_hold: Mutex::new(false),
            hold_lock: tokio::sync::Mutex::new(()),
            task: Mutex::new(None),
            scheduled: AtomicBool::new(false),
            core_stopped: AtomicBool::new(false),
            exit_asked: AtomicBool::new(false),
        };
        Self {
            inner: Arc::new(inner),
        }
    }

    /// The status for the UI, from memory. It never fails and never waits
    /// for the core.
    pub fn status(&self) -> UpdateStatus {
        self.inner.status_of(&lock(&self.inner.state))
    }

    /// `true` when this build can update (section 3).
    pub fn configured(&self) -> bool {
        self.inner.configured
    }

    /// Remote access as the rule of section 7.6 reads it: `true` when the
    /// handle of [`ServiceParts::remote`] says on or starting. The same value
    /// that `confirm(WhenIdle)` and the end of `Waiting` read (issue #604).
    pub fn remote_is_on(&self) -> bool {
        self.inner.remote.is_on()
    }

    /// `true` while the app must hold back an exit that it did not ask for
    /// (section 7.2, "No exit during the install"): the phase is
    /// `Installing`, the service did not ask for the restart, and the install
    /// step did not pass [`Timing::install_exit_limit`]. An AppImage moves
    /// its old file away before it writes the new one, so an exit in that
    /// time can leave no file at the place of the app.
    pub fn holds_exit(&self) -> bool {
        if self.inner.exit_asked.load(Ordering::SeqCst) {
            return false;
        }
        let state = lock(&self.inner.state);
        state.phase == UpdatePhase::Installing
            && state
                .installing_since
                .is_none_or(|since| since.elapsed() < self.inner.timing.install_exit_limit)
    }

    /// The result of the last install, from `update.json` (section 7.4).
    /// `state::start` gives it before the core starts.
    pub fn set_last_install(&self, result: Option<InstallResult>) {
        self.inner.change(|state| state.last_install = result);
    }

    /// Starts the service after `core://ready` (section 4): it keeps the
    /// core, reads the switch, sends the status, and starts the schedule of
    /// a configured build. A later call keeps the first schedule.
    pub async fn start(&self, core: Arc<dyn UpdateCore>) {
        *lock(&self.inner.core) = Some(Arc::clone(&core));
        let settings = core.update_settings().await.unwrap_or_else(|error| {
            tracing::warn!(%error, "cannot read the update settings: no request");
            UpdateSettings::OFF
        });
        self.inner.change(|state| {
            state.auto_check = settings.auto_check;
            state.skipped = settings.skipped_version;
        });
        if self.inner.configured && !self.inner.scheduled.swap(true, Ordering::SeqCst) {
            let inner = Arc::clone(&self.inner);
            let started = inner.clock.now();
            tokio::spawn(inner.schedule(started));
        }
    }

    /// `check_for_update`: a check now. Returns when the check ended.
    ///
    /// # Errors
    ///
    /// [`ServiceError::Unavailable`] when the build is not configured, the
    /// core has not started or the switch is off; [`ServiceError::Invalid`]
    /// when another step runs.
    pub async fn check_now(&self) -> Result<(), ServiceError> {
        let inner = &self.inner;
        let core = inner.usable_core().await?;
        drop(core);
        let run = inner.change_if(|state| {
            if state.phase != UpdatePhase::Idle {
                return (Err(ServiceError::Invalid(BUSY_TEXT.to_owned())), false);
            }
            state.run += 1;
            state.phase = UpdatePhase::Checking;
            (Ok(state.run), true)
        })?;
        let done = inner.spawn_step(run, true, Arc::clone(inner).run_check(run));
        let _ = done.await;
        Ok(())
    }

    /// `start_update`: starts the download of the offer. Returns when the
    /// download started.
    ///
    /// # Errors
    ///
    /// [`ServiceError::Unavailable`] as [`Self::check_now`];
    /// [`ServiceError::Invalid`] with no offer, for an offer that opens the
    /// release page (also when the place changed since the check), and when
    /// another step runs.
    pub async fn start_update(&self) -> Result<(), ServiceError> {
        Arc::clone(&self.inner).start_update().await
    }

    /// `confirm_update` (rows 8, 9 and 12).
    ///
    /// # Errors
    ///
    /// [`ServiceError::Invalid`] outside `Confirm` and `Waiting`, and for
    /// "when idle" while remote access is on (section 7.6).
    pub async fn confirm(&self, when: ConfirmWhen) -> Result<(), ServiceError> {
        Arc::clone(&self.inner).confirm(when).await
    }

    /// `cancel_update` (rows 5 and 10): back to `Idle` from `Downloading`,
    /// `Confirm` and `Waiting`. The offer stays, and the package is dropped.
    /// From `Waiting` the hold goes off: the command returns when the hub
    /// answered "off", or after [`Timing::hold_off_wait`] while "off" is
    /// sent again.
    ///
    /// # Errors
    ///
    /// [`ServiceError::Invalid`] in each other state.
    pub async fn cancel(&self) -> Result<(), ServiceError> {
        let inner = &self.inner;
        // The step ends now, but the phase stays until the hold is off
        // (row 10: "Hold off, then `Idle`"). A refusal changes nothing and
        // sends no event.
        let run = inner.change_if(|state| match state.phase {
            UpdatePhase::Downloading { .. }
            | UpdatePhase::Confirm { .. }
            | UpdatePhase::Waiting { .. }
                if !state.cancelling =>
            {
                state.run += 1;
                state.cancelling = true;
                state.package = None;
                (Ok(state.run), false)
            }
            _ => (
                Err(ServiceError::Invalid(NOTHING_TO_CANCEL_TEXT.to_owned())),
                false,
            ),
        })?;
        inner.abort_task();
        if inner.wants_hold() {
            inner.hold_off().await;
        }
        inner.change(|state| {
            if state.run == run {
                state.cancelling = false;
                state.phase = UpdatePhase::Idle;
            }
        });
        Ok(())
    }

    /// `skip_update`: hides the notice of the version of the offer
    /// (sections 4.2 and 5.2; review of PR #537: only that version).
    ///
    /// # Errors
    ///
    /// [`ServiceError::Invalid`] for another version,
    /// [`ServiceError::Internal`] when the store fails.
    pub async fn skip(
        &self,
        core: Arc<dyn UpdateCore>,
        version: String,
    ) -> Result<(), ServiceError> {
        let inner = &self.inner;
        let _write = inner.settings_lock.lock().await;
        let offered = lock(&inner.state)
            .offer
            .as_ref()
            .is_some_and(|offer| offer.release.version == version);
        if !offered {
            return Err(ServiceError::Invalid(SKIP_OTHER_TEXT.to_owned()));
        }
        let mut settings = core
            .update_settings()
            .await
            .map_err(ServiceError::Internal)?;
        settings.skipped_version = Some(version);
        core.save_update_settings(&settings)
            .await
            .map_err(ServiceError::Internal)?;
        inner.change(|state| {
            state.auto_check = settings.auto_check;
            state.skipped = settings.skipped_version;
        });
        Ok(())
    }

    /// `set_update_settings`: the switch (section 5.2). It keeps the skipped
    /// version. Off stops a running check or download at once (row 4).
    ///
    /// # Errors
    ///
    /// [`ServiceError::Internal`] when the store fails.
    pub async fn set_auto_check(
        &self,
        core: Arc<dyn UpdateCore>,
        auto_check: bool,
    ) -> Result<(), ServiceError> {
        let inner = &self.inner;
        let _write = inner.settings_lock.lock().await;
        let mut settings = core
            .update_settings()
            .await
            .map_err(ServiceError::Internal)?;
        settings.auto_check = auto_check;
        core.save_update_settings(&settings)
            .await
            .map_err(ServiceError::Internal)?;
        let stop = inner.change(|state| {
            state.auto_check = settings.auto_check;
            state.skipped = settings.skipped_version;
            // A cancel that runs ends the step itself.
            if auto_check || state.cancelling {
                return false;
            }
            match state.phase {
                UpdatePhase::Checking => {
                    state.run += 1;
                    state.phase = UpdatePhase::Idle;
                    true
                }
                UpdatePhase::Downloading { .. } => {
                    state.run += 1;
                    state.phase = UpdatePhase::Idle;
                    state.error = Some(UpdateError::Off.to_string());
                    true
                }
                _ => false,
            }
        });
        if stop {
            inner.abort_task();
        }
        Ok(())
    }

    /// `dismiss_update_result`: removes `last_install` and `error`.
    pub fn dismiss(&self) {
        self.inner.change(|state| {
            state.last_install = None;
            state.error = None;
        });
    }

    /// `open_release_page`: opens [`RELEASE_PAGE_URL`].
    ///
    /// # Errors
    ///
    /// [`ServiceError::Internal`] when the opener fails.
    pub async fn open_release_page(&self) -> Result<(), ServiceError> {
        let opener = Arc::clone(&self.inner.opener);
        tokio::task::spawn_blocking(move || opener.open(RELEASE_PAGE_URL))
            .await
            .map_err(|error| ServiceError::Internal(error.to_string()))?
            .map_err(ServiceError::Internal)
    }
}

impl Inner {
    fn status_of(&self, state: &State) -> UpdateStatus {
        UpdateStatus {
            current_version: self.version.clone(),
            configured: self.configured,
            auto_check: state.auto_check,
            last_check: state.last_check,
            offer: state.offer.as_ref().map(|offer| UpdateOffer {
                version: offer.release.version.clone(),
                date: offer.release.date.clone(),
                notes: cut_notes(offer.release.notes.as_deref()),
                action: offer.action,
                skipped: state.skipped.as_deref() == Some(offer.release.version.as_str()),
                path: offer.path.clone().filter(|_| shows_path(offer.action)),
            }),
            phase: state.phase.clone(),
            error: state.error.clone(),
            last_install: state.last_install.clone(),
            system: UpdateSystem::of_this_computer(),
            ad_hoc_signature: self.ad_hoc_signature,
        }
    }

    /// Changes the state and sends the new status, in the order of the
    /// changes.
    fn change<T>(&self, change: impl FnOnce(&mut State) -> T) -> T {
        self.change_if(|state| (change(state), true))
    }

    /// Changes the state, and sends the new status when `change` says so.
    fn change_if<T>(&self, change: impl FnOnce(&mut State) -> (T, bool)) -> T {
        let _order = lock(&self.emit_lock);
        let (value, status) = {
            let mut state = lock(&self.state);
            let (value, send) = change(&mut state);
            (value, send.then(|| self.status_of(&state)))
        };
        if let Some(status) = status {
            (self.emit)(&status);
        }
        value
    }

    fn attached(&self) -> Option<Arc<dyn UpdateCore>> {
        lock(&self.core).clone()
    }

    /// The core, when a request may go out now: the build is configured,
    /// the core started, and the switch is on (read now, section 5.2).
    async fn usable_core(&self) -> Result<Arc<dyn UpdateCore>, ServiceError> {
        if !self.configured {
            return Err(ServiceError::Unavailable(NOT_CONFIGURED_TEXT.to_owned()));
        }
        let core = self
            .attached()
            .ok_or_else(|| ServiceError::Unavailable(STARTING_TEXT.to_owned()))?;
        if !Self::switch_on(core.as_ref()).await {
            return Err(ServiceError::Unavailable(SWITCH_OFF_TEXT.to_owned()));
        }
        Ok(core)
    }

    /// The switch, read from the store before each request (section 5.2).
    /// A failed read is "off": the app then sends no request.
    async fn switch_on(core: &dyn UpdateCore) -> bool {
        match core.update_settings().await {
            Ok(settings) => settings.auto_check,
            Err(error) => {
                tracing::warn!(%error, "cannot read the update settings: no request");
                false
            }
        }
    }

    /// The action of the place now, on a blocking thread: the checks of
    /// section 6.1 touch the disk.
    async fn place_action(&self) -> PlaceFacts {
        let place = Arc::clone(&self.place);
        match tokio::task::spawn_blocking(move || place()).await {
            Ok(facts) => facts,
            Err(error) => {
                tracing::warn!(%error, "the check of the place stopped");
                PlaceFacts::of(UpdateAction::OpenPage {
                    reason: OpenPageReason::UnknownPackage,
                })
            }
        }
    }

    /// Runs `step` in a task. An abortable step goes into the slot of
    /// [`Self::abort_task`]. The receiver gets a value when the step and its
    /// clean-up ended. A step that panics removes the hold and gives `Idle`
    /// with [`STEP_STOPPED_TEXT`] (section 7).
    fn spawn_step(
        self: &Arc<Self>,
        run: u64,
        abortable: bool,
        step: impl Future<Output = ()> + Send + 'static,
    ) -> tokio::sync::oneshot::Receiver<()> {
        let handle = tokio::spawn(step);
        if abortable {
            *lock(&self.task) = Some((run, handle.abort_handle()));
        }
        let inner = Arc::clone(self);
        let (done, ended) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let result = handle.await;
            {
                let mut task = lock(&inner.task);
                if task.as_ref().is_some_and(|(of, _)| *of == run) {
                    *task = None;
                }
            }
            if let Err(error) = result
                && error.is_panic()
            {
                inner.after_panic(run).await;
            }
            let _ = done.send(());
        });
        ended
    }

    /// Stops the task of the abortable step.
    fn abort_task(&self) {
        if let Some((_, task)) = lock(&self.task).take() {
            task.abort();
        }
    }

    /// The clean-up after a step that panicked.
    async fn after_panic(self: &Arc<Self>, run: u64) {
        tracing::error!(run, "an update step stopped with a panic");
        if self.core_stopped.load(Ordering::SeqCst) {
            // The core is gone: the only way on is a restart in the old
            // version (section 7.2, step 7).
            self.write_failed(STEP_STOPPED_TEXT.to_owned()).await;
            self.restart();
            return;
        }
        let now = self.clock.now();
        let current = self.change(|state| {
            if state.run != run {
                return false;
            }
            if state.phase == UpdatePhase::Checking {
                // A check with no result is a failed check: the schedule
                // waits a full interval for the next one.
                state.last_check = Some(UpdateCheck { at: now, ok: false });
            }
            state.run += 1;
            state.phase = UpdatePhase::Idle;
            state.package = None;
            state.cancelling = false;
            state.error = Some(STEP_STOPPED_TEXT.to_owned());
            true
        });
        if current && self.wants_hold() {
            self.hold_off().await;
        }
    }

    fn wants_hold(&self) -> bool {
        *lock(&self.want_hold) || self.hold.is_on()
    }

    /// The hold on for the step `run`: `UpdateHold` first, then "on" to the
    /// hub (section 7.1). Each call answers the list again. A step that is
    /// not current any more (a cancel came) changes nothing: the check of
    /// the step and the change of the hold are under one lock, so a late
    /// "on" never comes after the "off" of the cancel.
    async fn hold_on(&self, run: u64) -> Result<Vec<WorkingMember>, HoldError> {
        {
            let mut want = lock(&self.want_hold);
            if lock(&self.state).run != run {
                return Err(HoldError::Failed("the step ended".to_owned()));
            }
            *want = true;
            self.hold.set(true);
        }
        let _turn = self.hold_lock.lock().await;
        if !*lock(&self.want_hold) {
            // A cancel came while this call waited for its turn: its "off"
            // owns the hold now.
            return Err(HoldError::Failed("the step ended".to_owned()));
        }
        let core = self.attached().ok_or(HoldError::Stopped)?;
        core.set_update_hold(true).await
    }

    /// The list of the agents that work, with no change of the hold: the
    /// hub answers a second "on" or "off" with the list and changes nothing.
    /// It waits for its turn at most [`Timing::poll`], so that a hub that
    /// refuses "off" for a long time does not stop the caller; the caller
    /// then keeps its last list.
    async fn working(&self) -> Result<Vec<WorkingMember>, HoldError> {
        let Ok(_turn) = tokio::time::timeout(self.timing.poll, self.hold_lock.lock()).await else {
            return Err(HoldError::Failed("the hold on new work is busy".to_owned()));
        };
        let on = *lock(&self.want_hold);
        let core = self.attached().ok_or(HoldError::Stopped)?;
        core.set_update_hold(on).await
    }

    /// The hold off. A task sends "off" until the hub answers with no error
    /// (review of PR #545), then clears `UpdateHold`. A new "on" ends the
    /// task. This call waits for the task at most
    /// [`Timing::hold_off_wait`].
    async fn hold_off(self: &Arc<Self>) {
        *lock(&self.want_hold) = false;
        let inner = Arc::clone(self);
        let task = tokio::spawn(async move { inner.release_hold().await });
        if tokio::time::timeout(self.timing.hold_off_wait, task)
            .await
            .is_err()
        {
            tracing::warn!("the hold on new work is not off yet; the app sends off again");
        }
    }

    /// Sends "off" until it passes. It holds the turn of the hold only for
    /// each call, not in the pause between two calls (review of PR #579).
    async fn release_hold(&self) {
        let mut pause = self.timing.hold_off_retry;
        loop {
            let answer = {
                let _turn = self.hold_lock.lock().await;
                if *lock(&self.want_hold) {
                    // A new "on" came: it owns the hold now.
                    return;
                }
                let Some(core) = self.attached() else {
                    break;
                };
                core.set_update_hold(false).await
            };
            match answer {
                Ok(_) => {
                    tracing::info!("the hold on new work is off");
                    break;
                }
                Err(HoldError::Stopped) => {
                    // A stopped hub keeps no hold: a new hub task starts
                    // with none.
                    tracing::info!("the hub stopped, and its hold ended with it");
                    break;
                }
                Err(error) => {
                    tracing::warn!(%error, "the hold on new work did not go off; the app sends off again");
                    tokio::time::sleep(pause).await;
                    pause = (pause * 2).min(Duration::from_secs(5));
                }
            }
        }
        let want = lock(&self.want_hold);
        if !*want {
            self.hold.set(false);
        }
    }

    /// The schedule of section 5.1: the first check 10 s after the start,
    /// then 6 hours after the last check. It looks at the wall clock each
    /// 10 minutes, so that a computer that slept checks soon after it wakes.
    async fn schedule(self: Arc<Self>, start: UnixMillis) {
        loop {
            let now = self.clock.now();
            let last = lock(&self.state).last_check;
            let next = last.map_or_else(
                || start.saturating_add(millis(self.timing.first_check)),
                |check| check.at.saturating_add(millis(self.timing.interval)),
            );
            if now >= next {
                let ran = Arc::clone(&self).scheduled_check().await;
                // No check now (the switch is off, or a step runs), or a
                // check that gave no result (it panicked): look again later.
                // A failed step always waits before the next try.
                if !ran || lock(&self.state).last_check == last {
                    self.clock
                        .sleep_until(now.saturating_add(millis(self.timing.wake)))
                        .await;
                }
                continue;
            }
            let wake = now.saturating_add(millis(self.timing.wake));
            self.clock.sleep_until(next.min(wake)).await;
        }
    }

    /// One check of the schedule. `false` when it did not run.
    async fn scheduled_check(self: Arc<Self>) -> bool {
        if self.usable_core().await.is_err() {
            return false;
        }
        let run = self.change_if(|state| {
            if state.phase != UpdatePhase::Idle {
                return (None, false);
            }
            state.run += 1;
            state.phase = UpdatePhase::Checking;
            (Some(state.run), true)
        });
        let Some(run) = run else {
            return false;
        };
        let done = self.spawn_step(run, true, Arc::clone(&self).run_check(run));
        let _ = done.await;
        true
    }

    /// Rows 1 and 2.
    async fn run_check(self: Arc<Self>, run: u64) {
        let result = self.source.check().await;
        let place = match &result {
            Ok(Some(_)) => Some(self.place_action().await),
            _ => None,
        };
        let now = self.clock.now();
        let download = self.change(|state| {
            if state.run != run {
                return false;
            }
            state.last_check = Some(UpdateCheck {
                at: now,
                ok: result.is_ok(),
            });
            state.phase = UpdatePhase::Idle;
            match result {
                Ok(None) => state.offer = None,
                Ok(Some(release)) => {
                    let place = place.unwrap_or(PlaceFacts::of(UpdateAction::OpenPage {
                        reason: OpenPageReason::UnknownPackage,
                    }));
                    tracing::info!(version = %release.version, action = ?place.action, "a newer version is available");
                    state.offer = Some(Offered {
                        release,
                        action: place.action,
                        path: place.path,
                    });
                }
                // One line in the log; the earlier offer stays (section 5.1).
                Err(error) => tracing::info!(%error, "the check for updates failed"),
            }
            self.update_now
                && state.offer.as_ref().is_some_and(|offer| {
                    offer.action == UpdateAction::Install
                        && state.skipped.as_deref() != Some(offer.release.version.as_str())
                })
        });
        if download {
            tracing::info!("{UPDATE_NOW_VARIABLE}: the download starts with no click");
            if let Err(error) = Arc::clone(&self).start_update().await {
                tracing::warn!(%error, "{UPDATE_NOW_VARIABLE}: the download did not start");
            }
        }
    }

    /// Row 3.
    async fn start_update(self: Arc<Self>) -> Result<(), ServiceError> {
        self.usable_core().await?;
        {
            let state = lock(&self.state);
            if state.phase != UpdatePhase::Idle {
                return Err(ServiceError::Invalid(BUSY_TEXT.to_owned()));
            }
            match &state.offer {
                None => return Err(ServiceError::Invalid(NO_OFFER_TEXT.to_owned())),
                Some(offer) if offer.action != UpdateAction::Install => {
                    return Err(ServiceError::Invalid(OPEN_PAGE_TEXT.to_owned()));
                }
                Some(_) => {}
            }
        }
        // The place again (section 6): it can change after the check.
        let place = self.place_action().await;
        // An event only for a change: a new action of the place, or the
        // start of the download. A refusal sends none.
        let (run, release) = self.change_if(|state| {
            if state.phase != UpdatePhase::Idle {
                return (Err(ServiceError::Invalid(BUSY_TEXT.to_owned())), false);
            }
            let Some(offer) = state.offer.as_mut() else {
                return (Err(ServiceError::Invalid(NO_OFFER_TEXT.to_owned())), false);
            };
            let old_action = offer.action;
            offer.set_place(place);
            if offer.action != UpdateAction::Install {
                let changed = offer.action != old_action;
                return (
                    Err(ServiceError::Invalid(OPEN_PAGE_TEXT.to_owned())),
                    changed,
                );
            }
            let release = offer.release.clone();
            state.run += 1;
            state.phase = UpdatePhase::Downloading {
                done: 0,
                total: None,
            };
            state.error = None;
            state.last_progress = None;
            (Ok((state.run, release)), true)
        })?;
        let step = Arc::clone(&self).run_download(run, release);
        drop(self.spawn_step(run, true, step));
        Ok(())
    }

    /// Rows 4, 6 and 7.
    async fn run_download(self: Arc<Self>, run: u64, release: Release) {
        let Some(core) = self.attached() else {
            return;
        };
        if !Self::switch_on(core.as_ref()).await {
            self.change(|state| {
                if state.run == run {
                    state.phase = UpdatePhase::Idle;
                    state.error = Some(UpdateError::Off.to_string());
                }
            });
            return;
        }
        let progress: ProgressFn = {
            let inner = Arc::clone(&self);
            Box::new(move |done, total| inner.progress(run, done, total))
        };
        let package = match self.source.download(&release, progress).await {
            Ok(package) => package,
            Err(error) => {
                tracing::info!(%error, "the download of the update failed");
                self.change(|state| {
                    if state.run == run {
                        state.phase = UpdatePhase::Idle;
                        state.error = Some(error.to_string());
                    }
                });
                return;
            }
        };
        // The place again, before any agent stops (section 6).
        let place = self.place_action().await;
        if place.action != UpdateAction::Install {
            self.change(|state| {
                if state.run == run {
                    state.phase = UpdatePhase::Idle;
                    if let Some(offer) = state.offer.as_mut() {
                        offer.set_place(place);
                    }
                }
            });
            return;
        }
        // The list of the agents that work, for the dialog. An unknown list
        // is not an empty list (owner decision D2: with agents at work the
        // dialog offers "Restart when they finish"): the phase stays
        // `Downloading` while the service asks again. A list that stays
        // unknown ends the step after [`LIST_READ_TRIES`] reads, with an
        // error and with no package (issue #585): the user then sees a
        // reason and "Try again", not a full bar with no end.
        let mut failed = 0;
        let working = loop {
            let error = match self.working().await {
                Ok(list) => break list,
                Err(HoldError::Stopped) => HoldError::Stopped.to_string(),
                Err(error) => {
                    failed += 1;
                    if failed == 1 {
                        tracing::warn!(%error, "cannot read the agents that work; the app asks again");
                    } else {
                        tracing::debug!(%error, failed, "cannot read the agents that work");
                    }
                    if failed < LIST_READ_TRIES {
                        tokio::time::sleep(self.timing.poll).await;
                        continue;
                    }
                    tracing::warn!(
                        failed,
                        "the agents that work stay unknown; the download is dropped"
                    );
                    LIST_UNKNOWN_TEXT.to_owned()
                }
            };
            self.change(|state| {
                if state.run == run && !state.cancelling {
                    state.phase = UpdatePhase::Idle;
                    state.error = Some(error);
                }
            });
            return;
        };
        let confirm = self.enter_confirm(run, Some(package), working);
        if confirm && self.update_now {
            tracing::info!("{UPDATE_NOW_VARIABLE}: the restart starts with no click");
            if let Err(error) = Arc::clone(&self).confirm(ConfirmWhen::Now).await {
                tracing::warn!(%error, "{UPDATE_NOW_VARIABLE}: the restart did not start");
            }
        }
    }

    /// `Confirm` with `working`, when the step `run` is current. It starts
    /// the task that reads the list again each [`Timing::poll`] (review of
    /// PR #579): the dialog can stay open for hours, and agents can start
    /// work in that time. `false` when the step is not current.
    fn enter_confirm(
        self: &Arc<Self>,
        run: u64,
        package: Option<Package>,
        working: Vec<WorkingMember>,
    ) -> bool {
        let next = self.change_if(|state| {
            if state.run != run || state.cancelling {
                return (None, false);
            }
            state.run += 1;
            if package.is_some() {
                state.package = package;
            }
            state.phase = UpdatePhase::Confirm { working };
            (Some(state.run), true)
        });
        let Some(next) = next else {
            return false;
        };
        drop(self.spawn_step(next, true, Arc::clone(self).run_confirm(next)));
        true
    }

    /// `Confirm`: the list of the agents that work, read again each
    /// [`Timing::poll`] with no change of the hold. A failed read keeps the
    /// last list.
    async fn run_confirm(self: Arc<Self>, run: u64) {
        loop {
            tokio::time::sleep(self.timing.poll).await;
            if lock(&self.state).run != run {
                return;
            }
            match self.working().await {
                Ok(list) => {
                    self.change_if(|state| {
                        let changed = state.run == run
                            && !state.cancelling
                            && matches!(&state.phase, UpdatePhase::Confirm { working } if *working != list);
                        if changed {
                            state.phase = UpdatePhase::Confirm { working: list };
                        }
                        ((), changed)
                    });
                }
                Err(HoldError::Stopped) => {
                    self.change(|state| {
                        if state.run == run && !state.cancelling {
                            state.run += 1;
                            state.phase = UpdatePhase::Idle;
                            state.package = None;
                            state.error = Some(HoldError::Stopped.to_string());
                        }
                    });
                    return;
                }
                Err(error) => {
                    tracing::debug!(%error, "cannot read the agents that work; the list stays");
                }
            }
        }
    }

    /// The progress of a download: at most one event each
    /// [`Timing::progress_gap`].
    fn progress(&self, run: u64, done: u64, total: Option<u64>) {
        let now = std::time::Instant::now();
        let gap = self.timing.progress_gap;
        self.change_if(|state| {
            if state.run != run || !matches!(state.phase, UpdatePhase::Downloading { .. }) {
                return ((), false);
            }
            state.phase = UpdatePhase::Downloading { done, total };
            let due = state
                .last_progress
                .is_none_or(|last| now.duration_since(last) >= gap);
            if due {
                state.last_progress = Some(now);
            }
            ((), due)
        });
    }

    /// Rows 8, 9 and 12.
    async fn confirm(self: Arc<Self>, when: ConfirmWhen) -> Result<(), ServiceError> {
        let remote_on = self.remote.is_on();
        // A refusal and a second "when idle" change nothing and send no
        // event.
        let next = self.change_if(|state| {
            let next = Self::confirm_step(state, when, remote_on);
            let send = matches!(next, Ok(Next::Install(_) | Next::Wait(_)));
            (next, send)
        })?;
        match next {
            Next::Install(run) => {
                // The task of `Confirm` or `Waiting`: its run is old now.
                self.abort_task();
                drop(self.spawn_step(run, false, Arc::clone(&self).run_install(run)));
            }
            Next::Wait(run) => {
                // The task of `Confirm`: its run is old now.
                self.abort_task();
                drop(self.spawn_step(run, true, Arc::clone(&self).run_waiting(run)));
            }
            Next::Nothing => {}
        }
        Ok(())
    }

    /// The change of the state for a confirm (rows 8, 9 and 12).
    fn confirm_step(
        state: &mut State,
        when: ConfirmWhen,
        remote_on: bool,
    ) -> Result<Next, ServiceError> {
        if state.cancelling {
            return Err(ServiceError::Invalid(NOT_ASKED_TEXT.to_owned()));
        }
        match (state.phase.clone(), when) {
            (UpdatePhase::Confirm { .. }, ConfirmWhen::WhenIdle) if remote_on => {
                Err(ServiceError::Invalid(REMOTE_ON_TEXT.to_owned()))
            }
            (UpdatePhase::Confirm { working }, ConfirmWhen::WhenIdle) => {
                state.run += 1;
                state.phase = UpdatePhase::Waiting { working };
                Ok(Next::Wait(state.run))
            }
            (UpdatePhase::Confirm { .. } | UpdatePhase::Waiting { .. }, ConfirmWhen::Now) => {
                state.run += 1;
                state.phase = UpdatePhase::Installing;
                state.installing_since = None;
                Ok(Next::Install(state.run))
            }
            (UpdatePhase::Waiting { .. }, ConfirmWhen::WhenIdle) => Ok(Next::Nothing),
            _ => Err(ServiceError::Invalid(NOT_ASKED_TEXT.to_owned())),
        }
    }

    /// `Waiting` (rows 9 and 11): the hold is on; the service asks the hub
    /// for the list each 2 s. It goes on only after two empty answers about
    /// 2 s apart (review of PR #545): a command that read `UpdateHold` just
    /// before it was set can start its work after the first answer.
    async fn run_waiting(self: Arc<Self>, run: u64) {
        let mut answer = self.hold_on(run).await;
        let mut empty_before = false;
        loop {
            if lock(&self.state).run != run {
                // A cancel or "Restart now" ended this step.
                return;
            }
            let empty = match &answer {
                Ok(list) => {
                    let list = list.clone();
                    let empty = list.is_empty();
                    self.change_if(|state| {
                        let changed = state.run == run
                            && matches!(&state.phase, UpdatePhase::Waiting { working } if *working != list);
                        if changed {
                            state.phase = UpdatePhase::Waiting { working: list };
                        }
                        ((), changed)
                    });
                    empty
                }
                Err(HoldError::Stopped) => {
                    // The core is gone, so no agent works, but no install
                    // either: back to `Idle`.
                    self.hold_off().await;
                    self.change(|state| {
                        if state.run == run && !state.cancelling {
                            state.run += 1;
                            state.phase = UpdatePhase::Idle;
                            state.package = None;
                            state.error = Some(HoldError::Stopped.to_string());
                        }
                    });
                    return;
                }
                Err(error) => {
                    // An unknown list is not an empty list.
                    tracing::warn!(%error, "cannot read the agents that work");
                    false
                }
            };
            if empty && empty_before {
                if self.remote.is_on() {
                    // Row 11 with remote access on: only a click at the
                    // computer starts the install (section 7.6).
                    self.hold_off().await;
                    let waiting = {
                        let state = lock(&self.state);
                        state.run == run && matches!(state.phase, UpdatePhase::Waiting { .. })
                    };
                    if waiting {
                        self.enter_confirm(run, None, Vec::new());
                    }
                } else {
                    let install = self.change(|state| {
                        if state.run != run || state.cancelling {
                            return None;
                        }
                        state.run += 1;
                        state.phase = UpdatePhase::Installing;
                        state.installing_since = None;
                        Some(state.run)
                    });
                    if let Some(install) = install {
                        drop(self.spawn_step(
                            install,
                            false,
                            Arc::clone(&self).run_install(install),
                        ));
                    }
                }
                return;
            }
            empty_before = empty;
            let pause = if empty {
                self.timing.second_ask
            } else {
                self.timing.poll
            };
            tokio::time::sleep(pause).await;
            answer = self.hold_on(run).await;
        }
    }

    /// The install of section 7.2. No cancel after its start.
    async fn run_install(self: Arc<Self>, run: u64) {
        lock(&self.state).installing_since = Some(std::time::Instant::now());
        // The hold (row 8 sets it here; from `Waiting` it is on already, and
        // a second "on" changes nothing).
        if let Err(HoldError::Stopped) = self.hold_on(run).await {
            self.back_to_idle(run, Some(HoldError::Stopped.to_string()))
                .await;
            return;
        }
        // 1. The place again, just before the install (review of PR #542).
        let place = self.place_action().await;
        if place.action != UpdateAction::Install {
            tracing::info!(action = ?place.action, "the place changed: no install");
            self.change(|state| {
                if let Some(offer) = state.offer.as_mut() {
                    offer.set_place(place);
                }
            });
            self.back_to_idle(run, None).await;
            return;
        }
        let taken = {
            let mut state = lock(&self.state);
            match (state.package.take(), state.offer.as_ref()) {
                (Some(package), Some(offer)) => Some((package, offer.release.clone())),
                _ => None,
            }
        };
        let Some((package, release)) = taken else {
            self.back_to_idle(run, Some("the downloaded update is gone".to_owned()))
                .await;
            return;
        };
        // 2. `update.json` with the step `installing`.
        let record =
            record::InstallRecord::installing(&self.version, &release.version, self.clock.now());
        if let Err(error) = self.write_record(record).await {
            self.back_to_idle(
                run,
                Some(format!("cannot write the record of the update: {error}")),
            )
            .await;
            return;
        }
        // 3. and 4. Remote access, `Core::shutdown`, the watchdog, and no
        // live recorded child. From here the only way on is a restart.
        self.core_stopped.store(true, Ordering::SeqCst);
        tracing::info!(to = %release.version, "the core stops for the install");
        if let Err(error) = self.life.stop_core().await {
            tracing::error!(%error, "the core did not stop cleanly: no install, restart in this version");
            self.write_failed(error.to_string()).await;
            self.change(|state| state.error = Some(error.to_string()));
            self.restart();
            return;
        }
        // 5. The install, on a blocking thread (review of PR #542: never on
        // the main thread).
        let source = Arc::clone(&self.source);
        let installing = release.clone();
        let result = tokio::task::spawn_blocking(move || source.install(&installing, package))
            .await
            .unwrap_or_else(|error| {
                Err(UpdateError::Install(format!(
                    "the install stopped: {error}"
                )))
            });
        match result {
            // 6.
            Ok(()) => {
                tracing::info!(to = %release.version, "the update is installed; the app starts again");
                self.write_step(record::InstallStep::Installed, None).await;
                self.restart();
            }
            // The one failure with no restart (section 7.2).
            // The path can name the home folder: only at debug level in
            // the log.
            Err(UpdateError::PreviousAppNotRestored { path }) => {
                tracing::error!("the update failed, and the app could not be put back");
                tracing::debug!(previous_app = %path, "the earlier app");
                let text = UpdateError::PreviousAppNotRestored { path: path.clone() }.to_string();
                let previous_app = Some(path).filter(|path| !path.is_empty());
                self.write_failed(text).await;
                self.change(|state| {
                    state.phase = UpdatePhase::Broken {
                        text: BROKEN_TEXT.to_owned(),
                        previous_app,
                    };
                    state.error = None;
                });
            }
            // 7.
            // The text of an install error can name a path: only at debug
            // level in the log.
            Err(error) => {
                tracing::error!("the install failed; the app starts again in this version");
                tracing::debug!(%error, "the error of the install");
                self.write_failed(error.to_string()).await;
                self.change(|state| state.error = Some(error.to_string()));
                self.restart();
            }
        }
    }

    /// Asks for the restart of the app: from now an exit is not held back.
    fn restart(&self) {
        self.exit_asked.store(true, Ordering::SeqCst);
        self.life.restart();
    }

    /// The hold off, then `Idle` with `error`: a failure before the stop of
    /// the core. The package goes.
    async fn back_to_idle(self: &Arc<Self>, run: u64, error: Option<String>) {
        self.hold_off().await;
        self.change(|state| {
            if state.run == run {
                state.run += 1;
                state.phase = UpdatePhase::Idle;
                state.package = None;
                state.installing_since = None;
                if error.is_some() {
                    state.error.clone_from(&error);
                }
            }
        });
    }

    /// Writes `record` to the data directory of the core.
    async fn write_record(&self, record: record::InstallRecord) -> std::io::Result<()> {
        let dir = self
            .attached()
            .and_then(|core| core.data_dir())
            .ok_or_else(|| std::io::Error::other("the core has no data directory"))?;
        tokio::task::spawn_blocking(move || record::write(&dir, &record))
            .await
            .map_err(std::io::Error::other)?
    }

    /// Writes the record of the current offer at `step`. A failure gives a
    /// warning: the app starts again in any case.
    async fn write_step(&self, step: record::InstallStep, error: Option<String>) {
        let to = lock(&self.state)
            .offer
            .as_ref()
            .map(|offer| offer.release.version.clone())
            .unwrap_or_default();
        let record = record::InstallRecord::installing(&self.version, &to, self.clock.now())
            .with_step(step, error, self.clock.now());
        if let Err(error) = self.write_record(record).await {
            tracing::warn!(%error, ?step, "cannot write the record of the update");
        }
    }

    async fn write_failed(&self, error: String) {
        self.write_step(record::InstallStep::Failed, Some(error))
            .await;
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use serde_json::Value;

    use super::*;

    fn manifest_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
    }

    fn files_under(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                files_under(&path, out);
            } else {
                out.push(path);
            }
        }
    }

    /// Issue U1, acceptance: the webview gets no permission of the updater
    /// plugin (sections 1 and 11, T8). The test reads each file of
    /// `capabilities/`, also the generated `commands.json`.
    #[test]
    fn no_capability_grants_an_updater_permission() {
        let mut files = Vec::new();
        files_under(&manifest_dir().join("capabilities"), &mut files);
        assert!(!files.is_empty());
        for file in files {
            let text = std::fs::read_to_string(&file).unwrap();
            assert!(
                !text.to_lowercase().contains("updater"),
                "{} names the updater; the webview must get no permission of it",
                file.display()
            );
        }
    }

    /// The one endpoint of section 3.
    const SECTION_3_ENDPOINT: &str =
        "https://github.com/adam-hanna/ai-chatrooms/releases/latest/download/latest.json";

    /// Each `dangerous…` and downgrade key at any depth, in both spellings
    /// of the plugin.
    fn weakening_keys(value: &Value, path: &str, found: &mut Vec<String>) {
        if let Some(object) = value.as_object() {
            for (key, inner) in object {
                let here = format!("{path}.{key}");
                let lower = key.to_lowercase();
                if lower.starts_with("dangerous") || lower.replace('-', "") == "allowdowngrades" {
                    found.push(here.clone());
                }
                weakening_keys(inner, &here, found);
            }
        }
    }

    /// The key ID of the owner's update key (section 16, U6, the key commit).
    /// The test decodes the committed key and compares its ID, so that a bad
    /// edit of the key fails on the PR, before the job `version` of a run
    /// from a tag.
    const OWNER_KEY_ID: &str = "72290AAE2A1FB032";

    /// The keys of `plugins.updater` of section 3, and no other.
    const SECTION_3_KEYS: [&str; 4] = ["endpoints", "pubkey", "requireSignedVersion", "windows"];

    /// Standard base64 with padding, strict: `None` for each other text
    /// (a space, a line end, a missing pad).
    fn strict_base64(text: &str) -> Option<Vec<u8>> {
        const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        if text.is_empty() || !text.len().is_multiple_of(4) {
            return None;
        }
        let body = text.trim_end_matches('=');
        if text.len() - body.len() > 2 {
            return None;
        }
        let mut bits = 0u32;
        let mut count = 0;
        let mut out = Vec::new();
        for byte in body.bytes() {
            let value = ALPHABET.iter().position(|&a| a == byte)?;
            bits = (bits << 6) | u32::try_from(value).ok()?;
            count += 6;
            if count >= 8 {
                count -= 8;
                out.push(u8::try_from((bits >> count) & 0xff).ok()?);
            }
        }
        Some(out)
    }

    /// The key ID of a `pubkey` value: the text is base64 of the two lines
    /// of a minisign public key; the second line is base64 of `Ed`, the
    /// key ID (8 bytes, little-endian) and the 32 bytes of the key. The ID
    /// in the comment line must be the same.
    fn key_id_of(pubkey: &str) -> Option<String> {
        let text = String::from_utf8(strict_base64(pubkey)?).ok()?;
        let mut lines = text.strip_suffix('\n')?.split('\n');
        let comment = lines.next()?;
        let key = strict_base64(lines.next()?)?;
        if lines.next().is_some() || key.len() != 42 || &key[..2] != b"Ed" {
            return None;
        }
        let id: String = key[2..10]
            .iter()
            .rev()
            .map(|b| format!("{b:02X}"))
            .collect();
        (comment == format!("untrusted comment: minisign public key: {id}")).then_some(id)
    }

    /// The configuration files that Tauri can merge into a build, other than
    /// `tauri.conf.json`: each `tauri.<name>.conf.json` (or `.json5`) and
    /// `Tauri.<name>.toml` in `src-tauri/`. Tauri merges the file of the
    /// platform of the build; the release builds also give
    /// `tauri.notices.conf.json` with `--config`.
    fn merged_config_files(dir: &std::path::Path) -> Vec<PathBuf> {
        let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                let name = path.file_name().unwrap().to_string_lossy().to_lowercase();
                name != "tauri.conf.json"
                    && name.starts_with("tauri.")
                    && (name.ends_with(".conf.json")
                        || name.ends_with(".conf.json5")
                        || name.ends_with(".toml"))
            })
            .collect();
        files.sort();
        files
    }

    /// A merged configuration file must not touch the updater: no `plugins`
    /// key, no updater key and no key that weakens it. The test reads the
    /// text, so it covers JSON, JSON5 and TOML.
    fn merged_file_errors(name: &str, text: &str) -> Vec<String> {
        [
            "plugins",
            "updater",
            "dangerous",
            "downgrade",
            "createupdaterartifacts",
        ]
        .iter()
        .filter(|word| text.to_lowercase().contains(*word))
        .map(|word| format!("{name} names {word}"))
        .collect()
    }

    /// The rules of section 3 for `tauri.conf.json`, after the key commit of
    /// U6: `plugins.updater` exists with exactly the keys of section 3,
    /// requires a signed version, has no key that weakens the plugin, has
    /// exactly the endpoint of section 3 and the passive Windows install,
    /// and holds the owner's public key (by its key ID). The bundle has no
    /// `createUpdaterArtifacts`. Each broken rule is one text.
    fn section_3_errors(config: &Value) -> Vec<String> {
        let mut errors = Vec::new();
        if config
            .get("bundle")
            .and_then(|bundle| bundle.get("createUpdaterArtifacts"))
            .is_some()
        {
            errors.push("bundle.createUpdaterArtifacts is set".to_owned());
        }
        let Some(updater) = config
            .get("plugins")
            .and_then(|plugins| plugins.get(UPDATER_CONFIG_KEY))
        else {
            errors.push("tauri.conf.json has no plugins.updater".to_owned());
            return errors;
        };
        let mut keys: Vec<&str> = updater
            .as_object()
            .map(|object| object.keys().map(String::as_str).collect())
            .unwrap_or_default();
        keys.sort_unstable();
        if keys != SECTION_3_KEYS {
            errors.push(format!(
                "plugins.updater has the keys {keys:?}, not {SECTION_3_KEYS:?}"
            ));
        }
        if updater.get("requireSignedVersion") != Some(&Value::Bool(true)) {
            errors.push("requireSignedVersion is not true".to_owned());
        }
        weakening_keys(updater, "plugins.updater", &mut errors);
        if updater.get("endpoints") != Some(&serde_json::json!([SECTION_3_ENDPOINT])) {
            errors.push(format!("endpoints is not [{SECTION_3_ENDPOINT}]"));
        }
        if updater.get("windows") != Some(&serde_json::json!({ "installMode": "passive" })) {
            errors.push("windows is not exactly { installMode: passive }".to_owned());
        }
        let pubkey = updater.get("pubkey").and_then(Value::as_str).unwrap_or("");
        match key_id_of(pubkey) {
            Some(id) if id == OWNER_KEY_ID => {}
            Some(id) => errors.push(format!("pubkey has the key ID {id}, not {OWNER_KEY_ID}")),
            None => {
                errors.push("pubkey is not a minisign public key in one line of base64".to_owned())
            }
        }
        errors
    }

    /// Sections 3 and 12.1, on the configuration of this checkout. After the
    /// key commit of U6, a `tauri.conf.json` with no `plugins.updater` fails.
    #[test]
    fn the_updater_configuration_keeps_the_rules_of_section_3() {
        let text = std::fs::read_to_string(manifest_dir().join("tauri.conf.json")).unwrap();
        let config: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(section_3_errors(&config), Vec::<String>::new());
        assert!(SECTION_3_ENDPOINT.starts_with(RELEASE_ENDPOINT_PREFIX));
        let files = merged_config_files(&manifest_dir());
        assert!(
            files
                .iter()
                .any(|path| path.ends_with("tauri.linux.conf.json")),
            "the scan must see tauri.linux.conf.json: {files:?}"
        );
        for path in files {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let text = std::fs::read_to_string(&path).unwrap();
            assert_eq!(merged_file_errors(&name, &text), Vec::<String>::new());
            // A JSON file can write a key name with escapes: check the parsed
            // key names too.
            if name.to_lowercase().ends_with(".json") {
                let value: Value = serde_json::from_str(&text).unwrap();
                assert_eq!(
                    merged_file_errors(&name, &key_names(&value)),
                    Vec::<String>::new()
                );
            }
        }
    }

    /// Each key name of a JSON value at any depth, one on each line.
    fn key_names(value: &Value) -> String {
        match value {
            Value::Object(object) => object
                .iter()
                .map(|(key, inner)| format!("{key}\n{}", key_names(inner)))
                .collect(),
            Value::Array(items) => items.iter().map(key_names).collect(),
            _ => String::new(),
        }
    }

    /// Standard base64 with padding, for the test cases only.
    fn base64_of(bytes: &[u8]) -> String {
        const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let n =
                chunk.iter().fold(0u32, |n, b| (n << 8) | u32::from(*b)) << (8 * (3 - chunk.len()));
            for index in 0..4 {
                if index <= chunk.len() {
                    out.push(char::from(
                        ALPHABET[((n >> (18 - 6 * index)) & 63) as usize],
                    ));
                } else {
                    out.push('=');
                }
            }
        }
        out
    }

    /// The key ID rule and the rule of the merged files, with texts made in
    /// the test.
    #[test]
    fn the_key_id_and_the_merged_files_are_checked() {
        let text = std::fs::read_to_string(manifest_dir().join("tauri.conf.json")).unwrap();
        let config: Value = serde_json::from_str(&text).unwrap();
        let pubkey = config["plugins"][UPDATER_CONFIG_KEY]["pubkey"]
            .as_str()
            .unwrap();
        assert_eq!(key_id_of(pubkey).as_deref(), Some(OWNER_KEY_ID));
        // The same key bytes with another ID, in the comment and in the key.
        let inner = String::from_utf8(strict_base64(pubkey).unwrap()).unwrap();
        let mut key = strict_base64(inner.lines().nth(1).unwrap()).unwrap();
        key[2] ^= 1;
        let id: String = key[2..10]
            .iter()
            .rev()
            .map(|b| format!("{b:02X}"))
            .collect();
        let other = base64_of(
            format!(
                "untrusted comment: minisign public key: {id}\n{}\n",
                base64_of(&key)
            )
            .as_bytes(),
        );
        assert_eq!(key_id_of(&other).as_deref(), Some(id.as_str()));
        assert_ne!(id, OWNER_KEY_ID);
        assert_eq!(base64_of(&strict_base64(pubkey).unwrap()), pubkey);
        // A comment that names another ID than the key bytes.
        let mixed = base64_of(inner.replace(OWNER_KEY_ID, &id).as_bytes());
        assert_eq!(key_id_of(&mixed), None);

        for text in [
            r#"{"plugins":{"updater":{"pubkey":"x"}}}"#,
            r#"{"plugins":{}}"#,
            r#"{"bundle":{"createUpdaterArtifacts":true}}"#,
            r#"{"x":{"dangerousInsecureTransportProtocol":true}}"#,
            "[plugins.updater]\nendpoints = []\n",
        ] {
            assert!(
                !merged_file_errors("tauri.macos.conf.json", text).is_empty(),
                "{text}"
            );
        }
        // Escaped key names pass the text scan, and the parsed key names
        // find them.
        let escaped: Value = serde_json::from_str(r#"{"plugins":{"updater":{}}}"#).unwrap();
        assert!(!merged_file_errors("tauri.macos.conf.json", &key_names(&escaped)).is_empty());
        assert_eq!(
            merged_file_errors(
                "tauri.macos.conf.json",
                r#"{"bundle":{"category":"DeveloperTool"}}"#
            ),
            Vec::<String>::new()
        );
    }

    /// The rules of section 3 refuse each change of the block of this
    /// checkout: no block, each weakening key, another endpoint, no public
    /// key.
    #[test]
    fn the_rules_of_section_3_refuse_each_weaker_block() {
        let text = std::fs::read_to_string(manifest_dir().join("tauri.conf.json")).unwrap();
        let good: Value = serde_json::from_str(&text).unwrap();
        let changed = |change: &dyn Fn(&mut serde_json::Map<String, Value>)| {
            let mut config = good.clone();
            change(
                config["plugins"][UPDATER_CONFIG_KEY]
                    .as_object_mut()
                    .unwrap(),
            );
            config
        };
        let mut no_block = good.clone();
        no_block.as_object_mut().unwrap().remove("plugins");
        let cases = [
            ("no block", no_block),
            (
                "no requireSignedVersion",
                changed(&|u| {
                    u.remove("requireSignedVersion");
                }),
            ),
            (
                "requireSignedVersion false",
                changed(&|u| {
                    u.insert("requireSignedVersion".into(), Value::Bool(false));
                }),
            ),
            (
                "kebab spelling",
                changed(&|u| {
                    u.insert("require-signed-version".into(), Value::Bool(true));
                }),
            ),
            (
                "allowDowngrades",
                changed(&|u| {
                    u.insert("allowDowngrades".into(), Value::Bool(false));
                }),
            ),
            (
                "allow-downgrades",
                changed(&|u| {
                    u.insert("allow-downgrades".into(), Value::Bool(true));
                }),
            ),
            (
                "dangerous key",
                changed(&|u| {
                    u.insert("dangerousAcceptInvalidCerts".into(), Value::Bool(false));
                }),
            ),
            (
                "nested dangerous key",
                changed(&|u| {
                    u.insert("windows".into(), serde_json::json!({ "dangerousX": true }));
                }),
            ),
            (
                "http endpoint",
                changed(&|u| {
                    u.insert(
                        "endpoints".into(),
                        serde_json::json!([SECTION_3_ENDPOINT.replacen("https", "http", 1)]),
                    );
                }),
            ),
            (
                "second endpoint",
                changed(&|u| {
                    u.insert(
                        "endpoints".into(),
                        serde_json::json!([SECTION_3_ENDPOINT, SECTION_3_ENDPOINT]),
                    );
                }),
            ),
            (
                "no pubkey",
                changed(&|u| {
                    u.remove("pubkey");
                }),
            ),
            (
                "pubkey with a line end",
                changed(&|u| {
                    let key = format!("{}\n", u["pubkey"].as_str().unwrap());
                    u.insert("pubkey".into(), Value::String(key));
                }),
            ),
            (
                "pubkey with one changed character",
                changed(&|u| {
                    let key = u["pubkey"].as_str().unwrap().replacen("dW5", "dW6", 1);
                    u.insert("pubkey".into(), Value::String(key));
                }),
            ),
            (
                "installMode basicUi",
                changed(&|u| {
                    u.insert(
                        "windows".into(),
                        serde_json::json!({ "installMode": "basicUi" }),
                    );
                }),
            ),
            (
                "no windows",
                changed(&|u| {
                    u.remove("windows");
                }),
            ),
            (
                "installerArgs",
                changed(&|u| {
                    u.insert(
                        "windows".into(),
                        serde_json::json!({ "installMode": "passive", "installerArgs": ["/x"] }),
                    );
                }),
            ),
            (
                "another key",
                changed(&|u| {
                    u.insert("headers".into(), serde_json::json!({}));
                }),
            ),
        ];
        let mut artifacts = good.clone();
        artifacts["bundle"]["createUpdaterArtifacts"] = Value::Bool(true);
        let cases = cases
            .into_iter()
            .chain([("createUpdaterArtifacts", artifacts)]);
        assert_eq!(section_3_errors(&good), Vec::<String>::new());
        for (name, config) in cases {
            assert!(!section_3_errors(&config).is_empty(), "{name}");
        }
    }

    /// Section 4.3 (review of PR #579): no log line of the updater above
    /// debug level holds a path. A check of the source text: each `info!`,
    /// `warn!` and `error!` call of these files names no path field and
    /// shows no path.
    #[test]
    fn no_log_line_above_debug_holds_a_path() {
        let src = manifest_dir().join("src");
        let files = [
            "update/mod.rs",
            "update/place.rs",
            "update/record.rs",
            "update/signature.rs",
            "update/source.rs",
            "lib.rs",
        ];
        let forbidden = [".display()", "path", "previous_app"];
        let mut found = Vec::new();
        for file in files {
            let text = std::fs::read_to_string(src.join(file)).unwrap();
            for level in ["info!(", "warn!(", "error!("] {
                let needle = format!("tracing::{level}");
                for (start, _) in text.match_indices(&needle) {
                    let call = &text[start + needle.len()..];
                    let (call, code) = log_call_code(call);
                    // The text of the strings may say "path"; the rest of
                    // the call counts: the fields before the message and
                    // the format arguments after it (issue #585).
                    let code = code.as_str();
                    if forbidden.iter().any(|word| code.contains(word)) {
                        found.push(format!("{file}: {call}"));
                    }
                }
            }
        }
        assert!(
            found.is_empty(),
            "a log line above debug level shows a path: {found:#?}"
        );
    }

    /// The text of one log call after `tracing::<level>!(`, up to the
    /// bracket that closes it, and the same text with the contents of each
    /// string literal removed.
    fn log_call_code(call: &str) -> (&str, String) {
        let (mut depth, mut in_text, mut escaped) = (1_usize, false, false);
        let mut code = String::new();
        let mut end = call.len();
        for (index, c) in call.char_indices() {
            match (in_text, c) {
                (true, '\\') if !escaped => escaped = true,
                (true, '"') if !escaped => {
                    in_text = false;
                    code.push('"');
                }
                (true, _) => escaped = false,
                (false, '"') => {
                    in_text = true;
                    code.push('"');
                }
                (false, '(') => {
                    depth += 1;
                    code.push(c);
                }
                (false, ')') => {
                    depth -= 1;
                    if depth == 0 {
                        end = index;
                        break;
                    }
                    code.push(c);
                }
                (false, _) => code.push(c),
            }
        }
        (&call[..end], code)
    }

    /// The scan of [`no_log_line_above_debug_holds_a_path`] sees a path in
    /// a field and in a format argument after the message, and not in the
    /// text of the message (issue #585).
    #[test]
    fn the_log_scan_sees_a_path_after_the_message() {
        let forbidden = |call: &str| {
            let (_, code) = log_call_code(call);
            [".display()", "path", "previous_app"]
                .iter()
                .any(|word| code.contains(word))
        };
        assert!(forbidden(r#"path = %path.display(), "the place"); x"#));
        assert!(forbidden(r#""the place: {}", path.display()); x"#));
        assert!(forbidden(
            r#""the place {} ({})", kind, previous_app.display(),
            ); x"#
        ));
        assert!(!forbidden(
            r#"%error, "the path \"x\" (of the app)"); path"#
        ));
        assert!(!forbidden(r#""the app path is {}", kind); path.display()"#));
    }

    /// A core that counts the calls of the hold.
    #[derive(Default)]
    struct CountingCore(std::sync::Mutex<Vec<bool>>);

    #[async_trait]
    impl UpdateCore for CountingCore {
        async fn update_settings(&self) -> Result<UpdateSettings, String> {
            Ok(UpdateSettings::OFF)
        }
        async fn save_update_settings(&self, _: &UpdateSettings) -> Result<(), String> {
            Ok(())
        }
        async fn set_update_hold(&self, on: bool) -> Result<Vec<WorkingMember>, HoldError> {
            self.0.lock().unwrap().push(on);
            Ok(Vec::new())
        }
        fn data_dir(&self) -> Option<PathBuf> {
            None
        }
    }

    struct NoLife;

    #[async_trait]
    impl AppLife for NoLife {
        async fn stop_core(&self) -> Result<(), StopError> {
            Ok(())
        }
        fn restart(&self) {}
    }

    struct NoOpener;

    impl OpenUrl for NoOpener {
        fn open(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
    }

    /// A service with no source, and a core that counts the calls of the
    /// hold.
    fn counting_service(timing: Timing) -> (UpdateService, Arc<CountingCore>, UpdateHold) {
        let hold = UpdateHold::default();
        let service = UpdateService::new(ServiceParts {
            current_version: "0.2.0".to_owned(),
            configured: false,
            source: Arc::new(NotConfiguredSource),
            life: Arc::new(NoLife),
            remote: Arc::new(crate::remote::RemoteAccess::default()),
            place: Arc::new(|| PlaceFacts::of(UpdateAction::Install)),
            opener: Arc::new(NoOpener),
            hold: hold.clone(),
            clock: Arc::new(crate::clock::ManualClock::new(0)),
            emit: Arc::new(|_| {}),
            timing,
            update_now: false,
            ad_hoc_signature: None,
        });
        let core = Arc::new(CountingCore::default());
        *lock(&service.inner.core) = Some(Arc::clone(&core) as Arc<dyn UpdateCore>);
        (service, core, hold)
    }

    /// Issue #585: an "on" that waits for its turn while a cancel takes the
    /// turn first and sends "off" sends nothing after it. Without the second
    /// check of the wanted hold, the late "on" leaves the hold of the hub on
    /// with no task that removes it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_on_that_lost_its_turn_to_an_off_sends_nothing() {
        let (service, core, hold) = counting_service(Timing::default());
        let inner = Arc::clone(&service.inner);
        let run = lock(&inner.state).run;
        // The release of a cancel has the turn.
        let turn = inner.hold_lock.lock().await;
        let on = tokio::spawn({
            let inner = Arc::clone(&inner);
            async move { inner.hold_on(run).await }
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !*lock(&inner.want_hold) {
            assert!(std::time::Instant::now() < deadline, "no hold_on");
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        // The cancel: the wanted hold goes off, the release sends "off" in
        // its turn and clears `UpdateHold`.
        *lock(&inner.want_hold) = false;
        core.0.lock().unwrap().push(false);
        hold.set(false);
        drop(turn);
        assert!(on.await.unwrap().is_err());
        assert_eq!(*core.0.lock().unwrap(), vec![false], "a late on");
        assert!(!hold.is_on());
    }

    /// Issue #585 (review of PR #579, P3-7): a read of the list waits for
    /// the turn of the hold at most [`Timing::poll`], so that a hub that
    /// refuses "off" for a long time does not stop the caller.
    #[tokio::test]
    async fn a_read_of_the_list_waits_for_its_turn_at_most_one_poll() {
        let (service, core, _hold) = counting_service(Timing {
            poll: Duration::from_millis(50),
            ..Timing::default()
        });
        let inner = &service.inner;
        let turn = inner.hold_lock.lock().await;
        let read = tokio::time::timeout(Duration::from_secs(5), inner.working()).await;
        assert!(
            matches!(read, Ok(Err(HoldError::Failed(_)))),
            "the read waited past its limit: {read:?}"
        );
        assert!(core.0.lock().unwrap().is_empty());
        drop(turn);
        assert!(inner.working().await.is_ok());
        assert_eq!(*core.0.lock().unwrap(), vec![false]);
    }

    /// Review of PR #579, P3-4: the "on" of a step that a cancel ended
    /// changes nothing: no flag, no `UpdateHold` and no call of the hub.
    #[tokio::test]
    async fn a_step_that_ended_sends_no_late_on() {
        let (service, core, hold) = counting_service(Timing::default());
        let current = lock(&service.inner.state).run;
        // A step whose number is old.
        assert!(service.inner.hold_on(current + 1).await.is_err());
        assert!(!*lock(&service.inner.want_hold));
        assert!(!hold.is_on());
        assert!(core.0.lock().unwrap().is_empty());
        // The current step sets the hold.
        assert!(service.inner.hold_on(current).await.is_ok());
        assert!(hold.is_on());
        assert_eq!(*core.0.lock().unwrap(), vec![true]);
    }

    #[test]
    fn a_package_shows_its_size_and_not_its_bytes() {
        let package = Package::new(vec![7; 3]);
        assert_eq!(package.len(), 3);
        assert!(!package.is_empty());
        assert_eq!(format!("{package:?}"), "Package { bytes: 3 }");
        assert_eq!(package.into_bytes(), vec![7; 3]);
    }

    #[test]
    fn the_release_page_is_on_the_release_endpoint_prefix() {
        assert!(RELEASE_PAGE_URL.starts_with(RELEASE_ENDPOINT_PREFIX));
    }

    #[test]
    fn the_notes_are_cut_to_the_limit() {
        let long = "é".repeat(MAX_UPDATE_NOTES_CHARS + 10);
        let cut = cut_notes(Some(&long)).unwrap();
        assert_eq!(cut.chars().count(), MAX_UPDATE_NOTES_CHARS);
        assert_eq!(cut_notes(None), None);
        assert_eq!(cut_notes(Some("short")).as_deref(), Some("short"));
    }

    #[test]
    fn the_default_times_are_the_times_of_the_design() {
        let timing = Timing::default();
        assert_eq!(timing.first_check, Duration::from_secs(10));
        assert_eq!(timing.interval, Duration::from_secs(6 * 3600));
        assert_eq!(timing.wake, Duration::from_secs(600));
        assert_eq!(timing.poll, Duration::from_secs(2));
        assert_eq!(timing.second_ask, Duration::from_secs(2));
        assert_eq!(timing.progress_gap, Duration::from_millis(250));
    }

    #[tokio::test]
    async fn the_source_of_a_build_that_is_not_configured_refuses_each_call() {
        let source = NotConfiguredSource;
        assert_eq!(source.check().await, Err(UpdateError::NotConfigured));
        let release = Release {
            version: "9.9.9".into(),
            date: None,
            notes: None,
        };
        assert!(matches!(
            source.download(&release, Box::new(|_, _| {})).await,
            Err(UpdateError::NotConfigured)
        ));
        assert_eq!(
            source.install(&release, Package::new(Vec::new())),
            Err(UpdateError::NotConfigured)
        );
    }
}
