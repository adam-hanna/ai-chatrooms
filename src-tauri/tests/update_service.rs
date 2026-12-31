//! The update service (`docs/design-updater.md`, sections 5, 6.4, 7 and
//! 12.1; issue U5).
//!
//! - Most tests drive `UpdateService` with fakes: a source that counts its
//!   calls, a life that records the stop of the core and the restart, a core
//!   that answers the hold from a script, and a manual clock for the
//!   schedule. No test sends a request, installs anything or restarts the
//!   app.
//! - The switch test with the real plugin uses a server on 127.0.0.1 and a
//!   test key that the test makes in memory, as `tests/update_server.rs`
//!   does. No key is in the repository.
//! - The service gets the real handle of remote access
//!   (`ai_chatrooms::remote::RemoteAccess`), as in `lib.rs` (issue #604).
//!   With no service in it, remote access is off. The tests of the rule of
//!   section 7.6 put the real remote service of the phone design in it, on
//!   or starting, from `tests/remote_rig/` on 127.0.0.1: no relay, no
//!   lookup, the key store in memory.
//! - The tests of the real core run `Core::start_with` with `FakeProvider`
//!   agents. The watchdog test runs the app binary as the watchdog. The
//!   restart-process test runs only where `platform::start_app_image` works
//!   (macOS and Linux; Windows answers `Unsupported`, and the test ends
//!   there).

mod common;
mod remote_rig;

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ai_chatrooms::cli_env::ProviderOptions;
use ai_chatrooms::clock::{ManualClock, WallClock};
use ai_chatrooms::commands::create_room_with;
use ai_chatrooms::drivers::DriverFactory;
use ai_chatrooms::drivers::fake::{FakeProvider, FakeScript, FakeStep, FakeTurn};
use ai_chatrooms::events::EventSink;
use ai_chatrooms::hub::{HubHandle, HubStart, PostOrigin};
use ai_chatrooms::model::{
    DeliveryState, MemberKind, MemberState, MessageDraft, ModeratorSettings, NewAgent,
    NewModerator, NewRoom, PermissionPreset, ProviderId, RoomSettings, TurnState, UpdateSettings,
};
use ai_chatrooms::process::platform::{self, IdentityCheck};
use ai_chatrooms::process::watchdog::{WatchdogEntry, WatchdogLink};
use ai_chatrooms::process::{ProcessManager, Signal, StopTarget};
use ai_chatrooms::remote::RemoteAccess as RemoteHandle;
use ai_chatrooms::state::{
    Core, CoreConfig, StopLimits, UpdateAtStart, UpdateHold, stop_core_for_update,
};
use ai_chatrooms::store::{DATABASE_FILE, Store};
use ai_chatrooms::update::place::PackageType;
use ai_chatrooms::update::record::{self, InstallRecord, InstallStep};
use ai_chatrooms::update::source::{
    Endpoint, Limits, PluginSource, SourceSettings, UrlRules, manifest_key, plugin,
};
use ai_chatrooms::update::{
    AppLife, BROKEN_TEXT, BUSY_TEXT, ConfirmWhen, HoldError, InstallResult, LIST_READ_TRIES,
    LIST_UNKNOWN_TEXT, NO_OFFER_TEXT, NOT_CONFIGURED_TEXT, OpenPageReason, OpenUrl, Package,
    PlaceFacts, ProgressFn, RELEASE_PAGE_URL, REMOTE_ON_TEXT, Release, RemoteAccess,
    STEP_STOPPED_TEXT, SWITCH_OFF_TEXT, ServiceError, ServiceParts, StopError, Timing,
    UpdateAction, UpdateCore, UpdateError, UpdatePhase, UpdateService, UpdateSource, UpdateStatus,
    UpdateSystem, WorkingMember,
};
use aichatrooms_remote::view::{RemoteAccessChange, RemoteState};
use aichatrooms_remote::wire::{self as remote_wire, CloseCode};
use async_trait::async_trait;
use common::{Sink, WAIT, eventually};
use serde_json::json;
use tauri::Manager;
use tauri::test::{mock_builder, mock_context, noop_assets};

/// The version of the app in the fake tests.
const CURRENT: &str = "0.2.0";
/// The version of the offer.
const OFFERED: &str = "9.9.9";
/// The place of the app that the fake place gives.
const PLACE: &str = "/Applications/AI Chatrooms.app";
/// The start of the manual clock.
const START: i64 = 1_798_000_000_000;
const HOUR: i64 = 60 * 60 * 1000;

/// The app binary: it runs as the watchdog with `--watchdog`.
const APP: &str = env!("CARGO_BIN_EXE_ai-chatrooms");

// ---------------------------------------------------------------------------
// The fakes
// ---------------------------------------------------------------------------

/// One shared record of the order of the steps.
type Log = Arc<Mutex<Vec<String>>>;

fn push(log: &Log, entry: impl Into<String>) {
    log.lock().unwrap().push(entry.into());
}

fn release() -> Release {
    Release {
        version: OFFERED.to_owned(),
        date: Some("2027-01-15T10:00:00Z".to_owned()),
        notes: Some("n".repeat(700)),
    }
}

/// A source with scripted answers. It counts each call.
struct FakeSource {
    log: Log,
    checks: AtomicUsize,
    downloads: AtomicUsize,
    installs: AtomicUsize,
    check_result: Mutex<Result<Option<Release>, UpdateError>>,
    /// When set, a download waits for it after its first progress call.
    gate: Mutex<Option<Arc<tokio::sync::Notify>>>,
    download_result: Mutex<Result<Vec<u8>, UpdateError>>,
    download_panics: AtomicBool,
    install_result: Mutex<Result<(), UpdateError>>,
    /// Each check panics.
    check_panics: AtomicBool,
    /// When set, the install waits until the test sends on it.
    install_gate: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
}

impl FakeSource {
    fn new(log: Log) -> Self {
        Self {
            log,
            checks: AtomicUsize::new(0),
            downloads: AtomicUsize::new(0),
            installs: AtomicUsize::new(0),
            check_result: Mutex::new(Ok(Some(release()))),
            gate: Mutex::new(None),
            download_result: Mutex::new(Ok(vec![1, 2, 3])),
            download_panics: AtomicBool::new(false),
            install_result: Mutex::new(Ok(())),
            check_panics: AtomicBool::new(false),
            install_gate: Mutex::new(None),
        }
    }

    fn calls(&self) -> usize {
        self.checks.load(Ordering::SeqCst)
            + self.downloads.load(Ordering::SeqCst)
            + self.installs.load(Ordering::SeqCst)
    }

    /// Makes each next download wait. Returns the handle that releases it.
    fn hold_downloads(&self) -> Arc<tokio::sync::Notify> {
        let gate = Arc::new(tokio::sync::Notify::new());
        *self.gate.lock().unwrap() = Some(Arc::clone(&gate));
        gate
    }
}

#[async_trait]
impl UpdateSource for FakeSource {
    async fn check(&self) -> Result<Option<Release>, UpdateError> {
        self.checks.fetch_add(1, Ordering::SeqCst);
        push(&self.log, "check");
        assert!(
            !self.check_panics.load(Ordering::SeqCst),
            "an expected test panic in a check"
        );
        self.check_result.lock().unwrap().clone()
    }

    async fn download(
        &self,
        release: &Release,
        mut progress: ProgressFn,
    ) -> Result<Package, UpdateError> {
        assert_eq!(release.version, OFFERED);
        self.downloads.fetch_add(1, Ordering::SeqCst);
        push(&self.log, "download");
        assert!(
            !self.download_panics.load(Ordering::SeqCst),
            "an expected test panic in a download"
        );
        progress(10, Some(100));
        let gate = self.gate.lock().unwrap().clone();
        if let Some(gate) = gate {
            gate.notified().await;
        }
        progress(100, Some(100));
        self.download_result
            .lock()
            .unwrap()
            .clone()
            .map(Package::new)
    }

    fn install(&self, release: &Release, package: Package) -> Result<(), UpdateError> {
        assert_eq!(release.version, OFFERED);
        assert_eq!(package.into_bytes(), vec![1, 2, 3]);
        self.installs.fetch_add(1, Ordering::SeqCst);
        push(&self.log, "install");
        let gate = self.install_gate.lock().unwrap().take();
        if let Some(gate) = gate {
            let _ = gate.recv();
        }
        self.install_result.lock().unwrap().clone()
    }
}

/// A life that records the stop and the restart. The stop also records the
/// step of `update.json` and the hold at that time, and the restart records
/// the step of `update.json` at that time.
struct FakeLife {
    log: Log,
    dir: PathBuf,
    hold: UpdateHold,
    stop_result: Mutex<Result<(), StopError>>,
    restarts: AtomicUsize,
}

#[async_trait]
impl AppLife for FakeLife {
    async fn stop_core(&self) -> Result<(), StopError> {
        let step = record::read(&self.dir).map(|record| record.step);
        push(
            &self.log,
            format!("stop_core record={step:?} hold={}", self.hold.is_on()),
        );
        self.stop_result.lock().unwrap().clone()
    }

    fn restart(&self) {
        let step = record::read(&self.dir).map(|record| record.step);
        push(&self.log, format!("restart record={step:?}"));
        // Issue #640: count last. Tests wait for this count and then read
        // the log, so the log must already hold the restart.
        self.restarts.fetch_add(1, Ordering::SeqCst);
    }
}

/// A core with a switch in memory and a hub that answers from a script.
struct FakeCore {
    log: Log,
    dir: PathBuf,
    settings: Mutex<UpdateSettings>,
    /// The answers of the next "on" calls, in order. With none left, each
    /// call answers `default_answer`.
    answers: Mutex<VecDeque<Result<Vec<WorkingMember>, HoldError>>>,
    /// The answers of the next "off" calls (the reads of the list in
    /// `Downloading` and `Confirm`), in order.
    off_answers: Mutex<VecDeque<Result<Vec<WorkingMember>, HoldError>>>,
    /// When set, an "on" call waits for it after it is recorded.
    on_gate: Mutex<Option<Arc<tokio::sync::Notify>>>,
    default_answer: Mutex<Vec<WorkingMember>>,
    /// Each call of the hold: on or off, and when.
    calls: Mutex<Vec<(bool, Instant)>>,
    /// The count of the next "off" calls that fail.
    off_failures: AtomicUsize,
    /// "On" panics.
    panic_on: AtomicBool,
}

impl FakeCore {
    fn hold_calls(&self) -> Vec<bool> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .map(|(on, _)| *on)
            .collect()
    }

    fn set_switch(&self, auto_check: bool) {
        self.settings.lock().unwrap().auto_check = auto_check;
    }
}

#[async_trait]
impl UpdateCore for FakeCore {
    async fn update_settings(&self) -> Result<UpdateSettings, String> {
        Ok(self.settings.lock().unwrap().clone())
    }

    async fn save_update_settings(&self, settings: &UpdateSettings) -> Result<(), String> {
        *self.settings.lock().unwrap() = settings.clone();
        Ok(())
    }

    async fn set_update_hold(&self, on: bool) -> Result<Vec<WorkingMember>, HoldError> {
        assert!(
            !(on && self.panic_on.load(Ordering::SeqCst)),
            "an expected test panic in the hold"
        );
        self.calls.lock().unwrap().push((on, Instant::now()));
        push(&self.log, if on { "hold on" } else { "hold off" });
        let gate = self.on_gate.lock().unwrap().clone();
        if let (true, Some(gate)) = (on, gate) {
            gate.notified().await;
        }
        if !on
            && self
                .off_failures
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                    left.checked_sub(1)
                })
                .is_ok()
        {
            return Err(HoldError::Failed("an expected test failure".to_owned()));
        }
        let queue = if on { &self.answers } else { &self.off_answers };
        if let Some(answer) = queue.lock().unwrap().pop_front() {
            return answer;
        }
        Ok(self.default_answer.lock().unwrap().clone())
    }

    fn data_dir(&self) -> Option<PathBuf> {
        Some(self.dir.clone())
    }
}

#[derive(Default)]
struct KeepUrl(Mutex<Vec<String>>);

impl OpenUrl for KeepUrl {
    fn open(&self, url: &str) -> Result<(), String> {
        self.0.lock().unwrap().push(url.to_owned());
        Ok(())
    }
}

fn working(name: &str) -> WorkingMember {
    WorkingMember {
        room: "parser".to_owned(),
        member: name.to_owned(),
        state: MemberState::Running,
    }
}

fn short_timing() -> Timing {
    Timing {
        first_check: Duration::from_secs(10),
        interval: Duration::from_secs(6 * 60 * 60),
        wake: Duration::from_secs(10 * 60),
        poll: Duration::from_millis(20),
        second_ask: Duration::from_millis(60),
        progress_gap: Duration::ZERO,
        hold_off_wait: Duration::from_secs(5),
        hold_off_retry: Duration::from_millis(5),
        install_exit_limit: Duration::from_secs(60),
    }
}

/// The service with its fakes.
struct Rig {
    service: UpdateService,
    source: Arc<FakeSource>,
    life: Arc<FakeLife>,
    core: Arc<FakeCore>,
    /// The real handle of remote access, as `lib.rs` gives it. Off until a
    /// test puts a service in it ([`LiveRemote::attach`]).
    remote: RemoteHandle,
    opener: Arc<KeepUrl>,
    place: Arc<Mutex<UpdateAction>>,
    statuses: Arc<Mutex<Vec<UpdateStatus>>>,
    /// `UpdateHold` at the time of each event.
    emitted_hold: Arc<Mutex<Vec<bool>>>,
    hold: UpdateHold,
    clock: Arc<ManualClock>,
    log: Log,
    _dir: tempfile::TempDir,
}

impl Rig {
    fn new(configured: bool, update_now: bool) -> Self {
        Self::with_source(configured, update_now, None)
    }

    fn with_source(
        configured: bool,
        update_now: bool,
        real: Option<Arc<dyn UpdateSource>>,
    ) -> Self {
        Self::build(configured, update_now, real, short_timing())
    }

    fn with_timing(timing: Timing) -> Self {
        Self::build(true, false, None, timing)
    }

    fn build(
        configured: bool,
        update_now: bool,
        real: Option<Arc<dyn UpdateSource>>,
        timing: Timing,
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let log: Log = Arc::default();
        let hold = UpdateHold::default();
        let source = Arc::new(FakeSource::new(Arc::clone(&log)));
        let life = Arc::new(FakeLife {
            log: Arc::clone(&log),
            dir: dir.path().to_path_buf(),
            hold: hold.clone(),
            stop_result: Mutex::new(Ok(())),
            restarts: AtomicUsize::new(0),
        });
        let core = Arc::new(FakeCore {
            log: Arc::clone(&log),
            dir: dir.path().to_path_buf(),
            settings: Mutex::new(UpdateSettings {
                auto_check: true,
                skipped_version: None,
            }),
            answers: Mutex::default(),
            off_answers: Mutex::default(),
            on_gate: Mutex::default(),
            default_answer: Mutex::default(),
            calls: Mutex::default(),
            off_failures: AtomicUsize::new(0),
            panic_on: AtomicBool::new(false),
        });
        let remote = RemoteHandle::default();
        let opener = Arc::new(KeepUrl::default());
        let place = Arc::new(Mutex::new(UpdateAction::Install));
        let statuses: Arc<Mutex<Vec<UpdateStatus>>> = Arc::default();
        let emitted_hold: Arc<Mutex<Vec<bool>>> = Arc::default();
        let clock = Arc::new(ManualClock::new(START));
        let service = UpdateService::new(ServiceParts {
            current_version: CURRENT.to_owned(),
            configured,
            source: real.unwrap_or_else(|| Arc::clone(&source) as Arc<dyn UpdateSource>),
            life: Arc::clone(&life) as Arc<dyn AppLife>,
            remote: Arc::new(remote.clone()) as Arc<dyn RemoteAccess>,
            place: {
                let place = Arc::clone(&place);
                Arc::new(move || PlaceFacts {
                    action: *place.lock().unwrap(),
                    path: Some(PLACE.to_owned()),
                })
            },
            opener: Arc::clone(&opener) as Arc<dyn OpenUrl>,
            hold: hold.clone(),
            clock: Arc::clone(&clock) as Arc<dyn WallClock>,
            emit: {
                let statuses = Arc::clone(&statuses);
                let emitted_hold = Arc::clone(&emitted_hold);
                let hold = hold.clone();
                Arc::new(move |status| {
                    statuses.lock().unwrap().push(status.clone());
                    emitted_hold.lock().unwrap().push(hold.is_on());
                })
            },
            timing,
            update_now,
            ad_hoc_signature: Some(true),
        });
        Self {
            service,
            source,
            life,
            core,
            remote,
            opener,
            place,
            statuses,
            emitted_hold,
            hold,
            clock,
            log,
            _dir: dir,
        }
    }

    async fn start(&self) {
        self.service
            .start(Arc::clone(&self.core) as Arc<dyn UpdateCore>)
            .await;
    }

    fn phase(&self) -> UpdatePhase {
        self.service.status().phase
    }

    fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }

    fn dir(&self) -> &Path {
        self._dir.path()
    }

    /// Started, with an offer from a check.
    async fn with_offer(configured: bool) -> Self {
        let rig = Self::new(configured, false);
        rig.start().await;
        rig.service.check_now().await.unwrap();
        assert_eq!(rig.service.status().offer.unwrap().version, OFFERED);
        rig
    }

    /// Started, with a downloaded package: the state `Confirm`.
    async fn in_confirm() -> Self {
        let rig = Self::with_offer(true).await;
        rig.service.start_update().await.unwrap();
        until("Confirm", || {
            matches!(rig.phase(), UpdatePhase::Confirm { .. })
        })
        .await;
        rig
    }
}

/// Waits until `check` is true, at most 10 s of real time.
async fn until(what: &str, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !check() {
        assert!(
            Instant::now() < deadline,
            "no progress while waiting for: {what}"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// A short real pause, for a check that something did not happen.
async fn pause() {
    tokio::time::sleep(Duration::from_millis(100)).await;
}

// ---------------------------------------------------------------------------
// The switch and the configuration (sections 3 and 5.2)
// ---------------------------------------------------------------------------

/// A build with no public key sends no request: no schedule, and a check or
/// a download is refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_build_that_is_not_configured_never_calls_the_source() {
    let rig = Rig::new(false, false);
    rig.start().await;
    for _ in 0..3 {
        rig.clock.advance(7 * HOUR);
        pause().await;
    }
    assert_eq!(
        rig.service.check_now().await,
        Err(ServiceError::Unavailable(NOT_CONFIGURED_TEXT.to_owned()))
    );
    assert_eq!(
        rig.service.start_update().await,
        Err(ServiceError::Unavailable(NOT_CONFIGURED_TEXT.to_owned()))
    );
    assert_eq!(rig.source.calls(), 0);
    assert!(!rig.service.status().configured);
}

/// The switch off: no call at the start, on the schedule or on a click.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_switch_off_gives_no_call_of_the_source() {
    let rig = Rig::new(true, false);
    rig.core.set_switch(false);
    rig.start().await;
    assert!(!rig.service.status().auto_check);
    rig.clock.advance(10_000);
    pause().await;
    rig.clock.advance(7 * HOUR);
    pause().await;
    assert_eq!(
        rig.service.check_now().await,
        Err(ServiceError::Unavailable(SWITCH_OFF_TEXT.to_owned()))
    );
    assert_eq!(
        rig.service.start_update().await,
        Err(ServiceError::Unavailable(SWITCH_OFF_TEXT.to_owned()))
    );
    assert_eq!(rig.source.calls(), 0);
}

/// The switch is read before each request: off in the store after the
/// start stops the next scheduled check.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_switch_is_read_before_each_request() {
    let rig = Rig::new(true, false);
    rig.source
        .check_result
        .lock()
        .unwrap()
        .clone_from(&Ok(None));
    rig.start().await;
    rig.clock.advance(10_000);
    // Issue #640: wait for the result in the status, not for the call of
    // the source. Else the clock can move before the service reads it, and
    // the next check is then not due 7 hours later.
    until("the result of the first check", || {
        rig.service.status().last_check.is_some()
    })
    .await;
    assert_eq!(rig.source.checks.load(Ordering::SeqCst), 1);
    assert_eq!(rig.service.status().last_check.unwrap().at, START + 10_000);
    rig.core.set_switch(false);
    rig.clock.advance(7 * HOUR);
    pause().await;
    assert_eq!(rig.source.checks.load(Ordering::SeqCst), 1);
}

/// Off during a download stops it at once (row 4), and a late result of the
/// download changes nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_switch_off_during_a_download_stops_it() {
    let rig = Rig::with_offer(true).await;
    let gate = rig.source.hold_downloads();
    rig.service.start_update().await.unwrap();
    until("the download runs", || {
        rig.source.downloads.load(Ordering::SeqCst) == 1
    })
    .await;
    rig.service
        .set_auto_check(Arc::clone(&rig.core) as Arc<dyn UpdateCore>, false)
        .await
        .unwrap();
    let status = rig.service.status();
    assert_eq!(status.phase, UpdatePhase::Idle);
    assert_eq!(status.error, Some(UpdateError::Off.to_string()));
    assert!(status.offer.is_some(), "the offer stays");
    gate.notify_one();
    pause().await;
    assert_eq!(rig.phase(), UpdatePhase::Idle);
    assert_eq!(rig.source.calls(), 2, "one check and one download");
    // The emitted state is the state of the service, not an idle status.
    let last = rig.statuses.lock().unwrap().last().cloned().unwrap();
    assert!(last.offer.is_some());
    assert!(!last.auto_check);
}

/// `set_update_settings` keeps the skipped version (section 5.2).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_switch_keeps_the_skipped_version() {
    let rig = Rig::with_offer(true).await;
    rig.service
        .skip(
            Arc::clone(&rig.core) as Arc<dyn UpdateCore>,
            OFFERED.to_owned(),
        )
        .await
        .unwrap();
    for on in [false, true] {
        rig.service
            .set_auto_check(Arc::clone(&rig.core) as Arc<dyn UpdateCore>, on)
            .await
            .unwrap();
        assert_eq!(
            *rig.core.settings.lock().unwrap(),
            UpdateSettings {
                auto_check: on,
                skipped_version: Some(OFFERED.to_owned()),
            }
        );
        let status = rig.service.status();
        assert_eq!(status.auto_check, on);
        assert!(status.offer.unwrap().skipped);
    }
}

// ---------------------------------------------------------------------------
// The schedule (section 5.1)
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_schedule_checks_ten_seconds_after_the_start_then_each_six_hours() {
    let rig = Rig::new(true, false);
    rig.source
        .check_result
        .lock()
        .unwrap()
        .clone_from(&Ok(None));
    rig.start().await;
    rig.clock.advance(9_000);
    pause().await;
    assert_eq!(rig.source.checks.load(Ordering::SeqCst), 0);
    rig.clock.advance(1_000);
    // Issue #640: wait for the result in the status, not for the call of
    // the source. The fake counts a check when the call starts, and the
    // service writes `last_check` only after the call returns.
    until("the result of the first check", || {
        rig.service.status().last_check.is_some()
    })
    .await;
    assert_eq!(rig.source.checks.load(Ordering::SeqCst), 1);
    let check = rig.service.status().last_check.unwrap();
    assert_eq!(check.at, START + 10_000);
    assert!(check.ok);

    // A computer that slept: the clock jumps 5 hours, then 1 more.
    rig.clock.advance(5 * HOUR);
    pause().await;
    assert_eq!(rig.source.checks.load(Ordering::SeqCst), 1);
    rig.clock.advance(HOUR);
    let second = START + 10_000 + 6 * HOUR;
    until("the result of the second check", || {
        rig.service
            .status()
            .last_check
            .is_some_and(|check| check.at == second)
    })
    .await;
    assert_eq!(rig.source.checks.load(Ordering::SeqCst), 2);
    assert!(rig.service.status().last_check.unwrap().ok);
}

/// Review of PR #579, P2-3: a check that panics is a failed check, and the
/// schedule waits before the next one. It never checks again at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_check_that_panics_waits_before_the_next_check() {
    let rig = Rig::new(true, false);
    rig.source.check_panics.store(true, Ordering::SeqCst);
    rig.start().await;
    rig.clock.advance(10_000);
    // Issue #640: wait for the failed check in the status, not for the call
    // of the source (the fake counts a check when the call starts).
    until("the result of the first check", || {
        rig.service.status().last_check.is_some()
    })
    .await;
    pause().await;
    pause().await;
    assert_eq!(
        rig.source.checks.load(Ordering::SeqCst),
        1,
        "no pause after a panic"
    );
    let status = rig.service.status();
    assert_eq!(status.phase, UpdatePhase::Idle);
    assert_eq!(status.error.as_deref(), Some(STEP_STOPPED_TEXT));
    let check = status.last_check.unwrap();
    assert!(!check.ok);
    // The next wake of the schedule finds no check due: the next check is
    // an interval after the failed one.
    rig.clock.advance(10 * 60 * 1000);
    pause().await;
    assert_eq!(rig.source.checks.load(Ordering::SeqCst), 1);
}

// ---------------------------------------------------------------------------
// The rows of section 7
// ---------------------------------------------------------------------------

/// Rows 1 and 2: an offer with its action and the notes cut to 600
/// characters; a failed check keeps the offer; no newer version clears it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_check_sets_keeps_and_clears_the_offer() {
    let rig = Rig::with_offer(true).await;
    let offer = rig.service.status().offer.unwrap();
    assert_eq!(offer.action, UpdateAction::Install);
    assert_eq!(offer.notes.unwrap().chars().count(), 600);
    assert!(rig.service.status().last_check.unwrap().ok);
    assert!(
        rig.statuses
            .lock()
            .unwrap()
            .iter()
            .any(|status| status.phase == UpdatePhase::Checking)
    );

    *rig.source.check_result.lock().unwrap() = Err(UpdateError::Check("offline".to_owned()));
    rig.service.check_now().await.unwrap();
    let status = rig.service.status();
    assert!(!status.last_check.unwrap().ok);
    assert!(status.offer.is_some(), "a failed check keeps the offer");
    assert_eq!(status.error, None, "a failed check shows no error");

    *rig.source.check_result.lock().unwrap() = Ok(None);
    rig.service.check_now().await.unwrap();
    assert_eq!(rig.service.status().offer, None);
}

/// Rows 3, 7, 8 and 13, and the order of section 7.2: `update.json`, the
/// stop of the core with the hold on, the install, the record `installed`,
/// the restart.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_install_runs_in_order_and_restarts() {
    let rig = Rig::in_confirm().await;
    assert_eq!(rig.phase(), UpdatePhase::Confirm { working: vec![] });
    assert!(
        rig.statuses
            .lock()
            .unwrap()
            .iter()
            .any(|status| matches!(status.phase, UpdatePhase::Downloading { .. }))
    );
    assert!(!rig.hold.is_on(), "the download does not hold new work");
    rig.service.confirm(ConfirmWhen::Now).await.unwrap();
    until("the restart", || {
        rig.life.restarts.load(Ordering::SeqCst) == 1
    })
    .await;
    let log = rig.log();
    let position = |entry: &str| {
        log.iter()
            .rposition(|seen| seen.starts_with(entry))
            .unwrap_or_else(|| panic!("no {entry} in {log:?}"))
    };
    assert!(position("hold on") < position("stop_core"), "{log:?}");
    assert!(
        log.contains(&"stop_core record=Some(Installing) hold=true".to_owned()),
        "{log:?}"
    );
    assert!(position("stop_core") < position("install"), "{log:?}");
    assert!(position("install") < position("restart"), "{log:?}");
    // `Installed` is in the record at the time of the restart, not later.
    assert!(
        log.contains(&"restart record=Some(Installed)".to_owned()),
        "{log:?}"
    );
    let written = record::read(rig.dir()).unwrap();
    assert_eq!(
        (written.from.as_str(), written.to.as_str(), written.step),
        (CURRENT, OFFERED, InstallStep::Installed)
    );
    assert_eq!(rig.phase(), UpdatePhase::Installing);
}

/// A second `start_update` and a check while a download runs are refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_second_start_update_is_refused() {
    let rig = Rig::with_offer(true).await;
    let gate = rig.source.hold_downloads();
    rig.service.start_update().await.unwrap();
    assert_eq!(
        rig.service.start_update().await,
        Err(ServiceError::Invalid(BUSY_TEXT.to_owned()))
    );
    assert_eq!(
        rig.service.check_now().await,
        Err(ServiceError::Invalid(BUSY_TEXT.to_owned()))
    );
    gate.notify_one();
    until("Confirm", || {
        matches!(rig.phase(), UpdatePhase::Confirm { .. })
    })
    .await;
    assert_eq!(rig.source.downloads.load(Ordering::SeqCst), 1);
}

/// Review of PR #579, P3-2: a refused `start_update` sends no event.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_refused_start_update_sends_no_event() {
    let rig = Rig::new(true, false);
    rig.start().await;
    let count = rig.statuses.lock().unwrap().len();
    assert_eq!(
        rig.service.start_update().await,
        Err(ServiceError::Invalid(NO_OFFER_TEXT.to_owned()))
    );
    assert_eq!(rig.statuses.lock().unwrap().len(), count);

    rig.service.check_now().await.unwrap();
    let gate = rig.source.hold_downloads();
    rig.service.start_update().await.unwrap();
    until("the first progress", || {
        rig.phase()
            == UpdatePhase::Downloading {
                done: 10,
                total: Some(100),
            }
    })
    .await;
    let count = rig.statuses.lock().unwrap().len();
    assert_eq!(
        rig.service.start_update().await,
        Err(ServiceError::Invalid(BUSY_TEXT.to_owned()))
    );
    assert_eq!(rig.statuses.lock().unwrap().len(), count);
    gate.notify_one();
}

/// Row 5: a cancel in `Downloading` gives `Idle` and keeps the offer. The
/// late end of the download changes nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cancel_in_downloading_gives_idle_and_keeps_the_offer() {
    let rig = Rig::with_offer(true).await;
    let gate = rig.source.hold_downloads();
    rig.service.start_update().await.unwrap();
    until("the download runs", || {
        rig.source.downloads.load(Ordering::SeqCst) == 1
    })
    .await;
    rig.service.cancel().await.unwrap();
    assert_eq!(rig.phase(), UpdatePhase::Idle);
    assert!(rig.service.status().offer.is_some());
    gate.notify_one();
    pause().await;
    assert_eq!(rig.phase(), UpdatePhase::Idle);
    assert!(rig.service.confirm(ConfirmWhen::Now).await.is_err());
    assert!(rig.service.cancel().await.is_err(), "nothing to cancel");
}

/// Row 4: a failed download (here a bad signature) gives `Idle` with the
/// error. The core did not change: no hold.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_download_gives_idle_with_the_error() {
    let rig = Rig::with_offer(true).await;
    *rig.source.download_result.lock().unwrap() =
        Err(UpdateError::Signature("not the key".to_owned()));
    rig.service.start_update().await.unwrap();
    until("Idle", || rig.phase() == UpdatePhase::Idle).await;
    let error = rig.service.status().error.unwrap();
    assert!(error.contains("signature"), "{error}");
    assert!(!rig.core.hold_calls().contains(&true));
    assert!(!rig.hold.is_on());
}

/// Row 6 and section 6: the place is asked again at `start_update` and
/// after the download.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_place_that_changed_stops_the_update_with_the_new_action() {
    let no_write = UpdateAction::OpenPage {
        reason: OpenPageReason::NoWriteAccess,
    };
    // At `start_update`.
    let rig = Rig::with_offer(true).await;
    *rig.place.lock().unwrap() = no_write;
    assert!(matches!(
        rig.service.start_update().await,
        Err(ServiceError::Invalid(_))
    ));
    assert_eq!(rig.service.status().offer.unwrap().action, no_write);
    assert_eq!(rig.source.downloads.load(Ordering::SeqCst), 0);

    // After the download.
    let rig = Rig::with_offer(true).await;
    let gate = rig.source.hold_downloads();
    rig.service.start_update().await.unwrap();
    until("the download runs", || {
        rig.source.downloads.load(Ordering::SeqCst) == 1
    })
    .await;
    *rig.place.lock().unwrap() = no_write;
    gate.notify_one();
    until("Idle", || rig.phase() == UpdatePhase::Idle).await;
    assert_eq!(rig.service.status().offer.unwrap().action, no_write);
    assert!(!rig.core.hold_calls().contains(&true));
}

/// Section 9.2 and issue U5: the offer gives the place of the app only for
/// the reasons whose text shows it, and the status gives the system.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_offer_gives_the_path_only_where_the_dialog_shows_it() {
    let cases = [
        (UpdateAction::Install, false),
        (
            UpdateAction::OpenPage {
                reason: OpenPageReason::DebPackage,
            },
            false,
        ),
        (
            UpdateAction::OpenPage {
                reason: OpenPageReason::ReadOnlyPlace,
            },
            false,
        ),
        (
            UpdateAction::OpenPage {
                reason: OpenPageReason::UnknownPackage,
            },
            false,
        ),
        (
            UpdateAction::OpenPage {
                reason: OpenPageReason::NoWriteAccess,
            },
            true,
        ),
        (
            UpdateAction::OpenPage {
                reason: OpenPageReason::SharedPlace,
            },
            true,
        ),
        (
            UpdateAction::OpenPage {
                reason: OpenPageReason::AppImageMissing,
            },
            true,
        ),
    ];
    for (action, shown) in cases {
        let rig = Rig::new(true, false);
        *rig.place.lock().unwrap() = action;
        rig.start().await;
        rig.service.check_now().await.unwrap();
        let status = rig.service.status();
        let offer = status.offer.unwrap();
        assert_eq!(offer.action, action);
        assert_eq!(offer.path.is_some(), shown, "{action:?}");
        if shown {
            assert_eq!(offer.path.as_deref(), Some(PLACE));
        }
        assert_eq!(status.system, UpdateSystem::of_this_computer());
    }
}

/// An offer whose action opens the release page never downloads.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_offer_that_opens_the_page_never_downloads() {
    let rig = Rig::new(true, false);
    *rig.place.lock().unwrap() = UpdateAction::OpenPage {
        reason: OpenPageReason::DebPackage,
    };
    rig.start().await;
    rig.service.check_now().await.unwrap();
    assert!(matches!(
        rig.service.start_update().await,
        Err(ServiceError::Invalid(_))
    ));
    assert_eq!(rig.source.downloads.load(Ordering::SeqCst), 0);
}

/// Row 7: the end of a download always gives `Confirm`, with the agents
/// that work, also when the list cannot be read.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_end_of_a_download_always_gives_confirm() {
    let rig = Rig::with_offer(true).await;
    *rig.core.default_answer.lock().unwrap() = vec![working("impl")];
    rig.service.start_update().await.unwrap();
    until("Confirm", || {
        matches!(rig.phase(), UpdatePhase::Confirm { .. })
    })
    .await;
    assert_eq!(
        rig.phase(),
        UpdatePhase::Confirm {
            working: vec![working("impl")]
        }
    );
    assert!(!rig.hold.is_on());

    // Review of PR #579: an unknown list is not an empty list. A failed read
    // keeps `Downloading`, and the service asks again.
    let rig = Rig::with_offer(true).await;
    {
        let mut answers = rig.core.off_answers.lock().unwrap();
        answers.push_back(Err(HoldError::Failed("a failed read".to_owned())));
        answers.push_back(Err(HoldError::Failed("a failed read".to_owned())));
        answers.push_back(Ok(vec![working("impl")]));
    }
    rig.service.start_update().await.unwrap();
    until("Confirm", || {
        matches!(rig.phase(), UpdatePhase::Confirm { .. })
    })
    .await;
    let first_confirm = rig
        .statuses
        .lock()
        .unwrap()
        .iter()
        .find(|status| matches!(status.phase, UpdatePhase::Confirm { .. }))
        .map(|status| status.phase.clone());
    assert_eq!(
        first_confirm,
        Some(UpdatePhase::Confirm {
            working: vec![working("impl")]
        }),
        "a failed read never shows that no agent works"
    );
    assert!(!rig.core.hold_calls().contains(&true));
}

/// Issue #585 (row 7): a list that stays unknown at the end of a download
/// ends the step after `LIST_READ_TRIES` reads: `Idle` with an error, the
/// offer kept, no hold and no `Confirm` with a list that nobody read.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_list_that_stays_unknown_ends_the_download_with_an_error() {
    let rig = Rig::with_offer(true).await;
    rig.core.off_failures.store(usize::MAX, Ordering::SeqCst);
    rig.service.start_update().await.unwrap();
    until("the end of the step", || {
        rig.service.status().error.is_some()
    })
    .await;
    let status = rig.service.status();
    assert_eq!(status.phase, UpdatePhase::Idle);
    assert_eq!(status.error.as_deref(), Some(LIST_UNKNOWN_TEXT));
    assert_eq!(status.offer.unwrap().version, OFFERED);
    let calls = rig.core.hold_calls();
    assert_eq!(
        calls,
        vec![false; LIST_READ_TRIES as usize],
        "one read each poll, and no hold"
    );
    // The reads are one poll apart (review of PR #589): a short failure of
    // the hub does not end the download at once.
    let times: Vec<Instant> = rig
        .core
        .calls
        .lock()
        .unwrap()
        .iter()
        .map(|(_, at)| *at)
        .collect();
    let poll = short_timing().poll;
    for pair in times.windows(2) {
        assert!(
            pair[1] - pair[0] >= poll,
            "two reads less than one poll apart"
        );
    }
    assert!(times[times.len() - 1] - times[0] >= poll * (LIST_READ_TRIES - 1));
    assert!(
        !rig.statuses
            .lock()
            .unwrap()
            .iter()
            .any(|status| matches!(status.phase, UpdatePhase::Confirm { .. })),
        "no Confirm with a list that nobody read"
    );
    pause().await;
    assert_eq!(rig.core.hold_calls().len(), calls.len(), "the reads go on");
    assert!(!rig.hold.is_on());
    // A new try works when the hub answers again.
    rig.core.off_failures.store(0, Ordering::SeqCst);
    rig.service.start_update().await.unwrap();
    until("Confirm", || {
        matches!(rig.phase(), UpdatePhase::Confirm { .. })
    })
    .await;
}

/// Row 7 (review of PR #589): a stopped hub ends the step at once, with
/// its error and with no second read.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stopped_hub_ends_the_download_at_once() {
    let rig = Rig::with_offer(true).await;
    rig.core
        .off_answers
        .lock()
        .unwrap()
        .push_back(Err(HoldError::Stopped));
    rig.service.start_update().await.unwrap();
    until("the end of the step", || {
        rig.service.status().error.is_some()
    })
    .await;
    let status = rig.service.status();
    assert_eq!(status.phase, UpdatePhase::Idle);
    assert_eq!(
        status.error.as_deref(),
        Some(HoldError::Stopped.to_string().as_str())
    );
    assert_eq!(status.offer.unwrap().version, OFFERED);
    pause().await;
    assert_eq!(rig.core.hold_calls(), vec![false], "one read, no hold");
    assert!(
        !rig.statuses
            .lock()
            .unwrap()
            .iter()
            .any(|status| matches!(status.phase, UpdatePhase::Confirm { .. }))
    );
}

/// Row 7 (review of PR #589): a list that stays unknown gives one warning
/// at the first failed read and one at the end; the reads between them log
/// only at debug level. The runtime has one thread, so that the capture
/// sees each task of the service.
#[tokio::test]
async fn a_list_that_stays_unknown_logs_two_warnings() {
    let capture = ai_chatrooms::logging::capture(tracing::Level::WARN);
    let rig = Rig::with_offer(true).await;
    rig.core.off_failures.store(usize::MAX, Ordering::SeqCst);
    rig.service.start_update().await.unwrap();
    until("the end of the step", || {
        rig.service.status().error.is_some()
    })
    .await;
    assert_eq!(
        rig.service.status().error.as_deref(),
        Some(LIST_UNKNOWN_TEXT)
    );
    let text = capture.text();
    let warnings: Vec<&str> = text
        .lines()
        .filter(|line| line.contains(" WARN ") && line.contains("agents that work"))
        .collect();
    assert_eq!(warnings.len(), 2, "{text}");
    assert!(warnings[0].contains("the app asks again"), "{text}");
    assert!(warnings[1].contains("the download is dropped"), "{text}");
}

/// Issue #585: the reads of the list in `Confirm` send an event only when
/// the list changed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_reads_of_confirm_send_no_event_for_the_same_list() {
    let rig = Rig::in_confirm().await;
    let reads = rig.core.hold_calls().len();
    let events = rig.statuses.lock().unwrap().len();
    until("three more reads", || {
        rig.core.hold_calls().len() >= reads + 3
    })
    .await;
    assert_eq!(rig.statuses.lock().unwrap().len(), events);
    *rig.core.default_answer.lock().unwrap() = vec![working("impl")];
    until("the event of the new list", || {
        rig.statuses.lock().unwrap().len() == events + 1
    })
    .await;
    let reads = rig.core.hold_calls().len();
    until("three more reads", || {
        rig.core.hold_calls().len() >= reads + 3
    })
    .await;
    assert_eq!(rig.statuses.lock().unwrap().len(), events + 1);
}

/// Review of PR #579 (owner decision D2): the list of `Confirm` is read
/// again each poll, so the dialog offers "Restart when they finish" when an
/// agent starts work while it is open. A failed read keeps the last list.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_list_of_confirm_follows_the_agents() {
    let rig = Rig::in_confirm().await;
    assert_eq!(rig.phase(), UpdatePhase::Confirm { working: vec![] });
    *rig.core.default_answer.lock().unwrap() = vec![working("impl")];
    until("the agent in the list", || {
        rig.phase()
            == UpdatePhase::Confirm {
                working: vec![working("impl")],
            }
    })
    .await;
    // The reads fail: the list stays.
    rig.core.off_failures.store(usize::MAX, Ordering::SeqCst);
    rig.core.default_answer.lock().unwrap().clear();
    pause().await;
    assert_eq!(
        rig.phase(),
        UpdatePhase::Confirm {
            working: vec![working("impl")]
        }
    );
    rig.core.off_failures.store(0, Ordering::SeqCst);
    until("the empty list", || {
        rig.phase() == UpdatePhase::Confirm { working: vec![] }
    })
    .await;
    // The reads never set the hold, and a cancel ends them.
    assert!(!rig.core.hold_calls().contains(&true));
    rig.service.cancel().await.unwrap();
    let count = rig.core.hold_calls().len();
    pause().await;
    assert_eq!(
        rig.core.hold_calls().len(),
        count,
        "the reads go on after a cancel"
    );
}

/// Row 10 from `Confirm`: back to `Idle`, the package is dropped, and the
/// hold was never on.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cancel_in_confirm_drops_the_package() {
    let rig = Rig::in_confirm().await;
    rig.service.cancel().await.unwrap();
    assert_eq!(rig.phase(), UpdatePhase::Idle);
    assert!(rig.service.status().offer.is_some());
    assert!(rig.service.confirm(ConfirmWhen::Now).await.is_err());
    assert!(!rig.hold.is_on());
    assert!(!rig.core.hold_calls().contains(&true));
}

/// Rows 9 and 11 and the review of PR #545: "Restart when they finish" sets
/// the hold, asks each poll, and goes on only after two empty answers about
/// `second_ask` apart. One empty answer between two lists does not install.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restart_when_they_finish_waits_for_two_empty_answers() {
    let rig = Rig::new(true, false);
    rig.start().await;
    rig.service.check_now().await.unwrap();
    rig.core
        .off_answers
        .lock()
        .unwrap()
        .push_back(Ok(vec![working("impl")]));
    {
        let mut answers = rig.core.answers.lock().unwrap();
        // `Waiting`: busy, empty, busy again, then empty two times.
        answers.push_back(Ok(vec![working("impl")]));
        answers.push_back(Ok(vec![]));
        answers.push_back(Ok(vec![working("review")]));
        answers.push_back(Ok(vec![]));
        answers.push_back(Ok(vec![]));
    }
    rig.service.start_update().await.unwrap();
    until("Confirm", || {
        matches!(rig.phase(), UpdatePhase::Confirm { .. })
    })
    .await;
    rig.service.confirm(ConfirmWhen::WhenIdle).await.unwrap();
    assert!(matches!(rig.phase(), UpdatePhase::Waiting { .. }));
    until("the restart", || {
        rig.life.restarts.load(Ordering::SeqCst) == 1
    })
    .await;
    assert!(rig.core.answers.lock().unwrap().is_empty());
    let statuses = rig.statuses.lock().unwrap().clone();
    assert!(statuses.iter().any(|status| status.phase
        == UpdatePhase::Waiting {
            working: vec![working("review")]
        }));
    // The two empty answers before the install came `second_ask` apart.
    let calls = rig.core.calls.lock().unwrap().clone();
    let on: Vec<Instant> = calls
        .iter()
        .filter(|(on, _)| *on)
        .map(|(_, at)| *at)
        .collect();
    assert!(on.len() >= 5, "{calls:?}");
    // The answers: busy, empty, busy, empty, empty; then the "on" of the
    // install, which changes nothing.
    assert_eq!(on.len(), 6, "{calls:?}");
    let (first_empty, second_empty) = (on[3], on[4]);
    assert!(rig.core.off_answers.lock().unwrap().is_empty());
    assert!(
        second_empty.duration_since(first_empty) >= short_timing().second_ask,
        "the second question came too early"
    );
    assert_eq!(rig.source.installs.load(Ordering::SeqCst), 1);
}

/// Row 9: with no agent at work, the install starts after the second
/// empty answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restart_when_they_finish_with_nobody_at_work_installs() {
    let rig = Rig::in_confirm().await;
    rig.service.confirm(ConfirmWhen::WhenIdle).await.unwrap();
    until("the restart", || {
        rig.life.restarts.load(Ordering::SeqCst) == 1
    })
    .await;
    assert_eq!(rig.source.installs.load(Ordering::SeqCst), 1);
}

/// Row 12: "Restart now" in `Waiting` installs at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restart_now_in_waiting_installs() {
    let rig = Rig::in_confirm().await;
    *rig.core.default_answer.lock().unwrap() = vec![working("impl")];
    rig.service.confirm(ConfirmWhen::WhenIdle).await.unwrap();
    until("the hold", || rig.hold.is_on()).await;
    // A second "when idle" changes nothing.
    rig.service.confirm(ConfirmWhen::WhenIdle).await.unwrap();
    rig.service.confirm(ConfirmWhen::Now).await.unwrap();
    until("the restart", || {
        rig.life.restarts.load(Ordering::SeqCst) == 1
    })
    .await;
    assert_eq!(rig.source.installs.load(Ordering::SeqCst), 1);
}

/// Row 10 from `Waiting`: the hold goes off, the wait ends, no install.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cancel_in_waiting_turns_the_hold_off() {
    let rig = Rig::in_confirm().await;
    *rig.core.default_answer.lock().unwrap() = vec![working("impl")];
    rig.service.confirm(ConfirmWhen::WhenIdle).await.unwrap();
    until("the hold", || rig.hold.is_on()).await;
    rig.core.off_failures.store(2, Ordering::SeqCst);
    rig.service.cancel().await.unwrap();
    assert_eq!(rig.phase(), UpdatePhase::Idle);
    assert!(!rig.hold.is_on());
    assert_eq!(rig.core.hold_calls().last(), Some(&false));
    // Row 10 (review of PR #579): the hold goes off first, then `Idle` and
    // its event. The event of the cancel is the last one, and the hold was
    // off at that time.
    let statuses = rig.statuses.lock().unwrap().clone();
    let holds = rig.emitted_hold.lock().unwrap().clone();
    assert_eq!(
        statuses.last().map(|status| &status.phase),
        Some(&UpdatePhase::Idle)
    );
    assert_eq!(
        holds.last(),
        Some(&false),
        "Idle came before the hold was off"
    );
    assert!(
        matches!(
            statuses[statuses.len() - 2].phase,
            UpdatePhase::Waiting { .. }
        ),
        "one Idle event, after Waiting"
    );
    let count = rig.core.hold_calls().len();
    pause().await;
    assert_eq!(rig.core.hold_calls().len(), count, "the wait still asks");
    assert_eq!(rig.source.installs.load(Ordering::SeqCst), 0);
    assert_eq!(rig.life.restarts.load(Ordering::SeqCst), 0);
    assert!(rig.service.confirm(ConfirmWhen::Now).await.is_err());
}

/// Issue #585 (row 10): while a cancel waits for the hold to go off, the
/// service refuses `confirm`. No install starts, and the cancel ends in
/// `Idle`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn confirm_is_refused_while_a_cancel_runs() {
    let rig = Arc::new(Rig::in_confirm().await);
    *rig.core.default_answer.lock().unwrap() = vec![working("impl")];
    rig.service.confirm(ConfirmWhen::WhenIdle).await.unwrap();
    until("the hold", || rig.hold.is_on()).await;
    rig.core.off_failures.store(usize::MAX, Ordering::SeqCst);
    let offs = rig.core.hold_calls().iter().filter(|on| !**on).count();
    let cancel = tokio::spawn({
        let rig = Arc::clone(&rig);
        async move { rig.service.cancel().await }
    });
    until("a refused off of the cancel", || {
        rig.core.hold_calls().iter().filter(|on| !**on).count() > offs
    })
    .await;
    assert!(!cancel.is_finished(), "the cancel waits for the hold");
    for when in [ConfirmWhen::Now, ConfirmWhen::WhenIdle] {
        assert!(matches!(
            rig.service.confirm(when).await,
            Err(ServiceError::Invalid(_))
        ));
    }
    rig.core.off_failures.store(0, Ordering::SeqCst);
    cancel.await.unwrap().unwrap();
    assert_eq!(rig.phase(), UpdatePhase::Idle);
    assert!(!rig.hold.is_on());
    pause().await;
    assert_eq!(rig.source.installs.load(Ordering::SeqCst), 0);
    assert_eq!(rig.life.restarts.load(Ordering::SeqCst), 0);
    // The cancel ended: a new download and confirm work again.
    rig.service.start_update().await.unwrap();
    until("Confirm", || {
        matches!(rig.phase(), UpdatePhase::Confirm { .. })
    })
    .await;
}

/// Review of PR #545: a failed "off" is sent again until it passes, and
/// `UpdateHold` stays on until then.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_off_is_sent_again_until_it_passes() {
    let rig = Rig::in_confirm().await;
    *rig.core.default_answer.lock().unwrap() = vec![working("impl")];
    rig.service.confirm(ConfirmWhen::WhenIdle).await.unwrap();
    until("the hold", || rig.hold.is_on()).await;
    rig.core.off_failures.store(3, Ordering::SeqCst);
    rig.service.cancel().await.unwrap();
    assert!(!rig.hold.is_on());
    let calls = rig.core.hold_calls();
    let offs_at_end = calls.iter().rev().take_while(|on| !**on).count();
    assert_eq!(
        offs_at_end, 4,
        "three failed offs and one that passed: {calls:?}"
    );
}

/// Review of PR #579, P2-6: `UpdateHold` stays on while the hub refuses
/// "off", also after the cancel returned, and goes off only after "off"
/// passed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_hold_stays_on_while_the_hub_refuses_off() {
    let rig = Rig::with_timing(Timing {
        hold_off_wait: Duration::from_millis(30),
        ..short_timing()
    });
    rig.start().await;
    rig.service.check_now().await.unwrap();
    rig.service.start_update().await.unwrap();
    until("Confirm", || {
        matches!(rig.phase(), UpdatePhase::Confirm { .. })
    })
    .await;
    *rig.core.default_answer.lock().unwrap() = vec![working("impl")];
    rig.service.confirm(ConfirmWhen::WhenIdle).await.unwrap();
    until("the hold", || rig.hold.is_on()).await;
    rig.core.off_failures.store(usize::MAX, Ordering::SeqCst);
    rig.service.cancel().await.unwrap();
    assert_eq!(rig.phase(), UpdatePhase::Idle);
    assert!(
        rig.hold.is_on(),
        "the hold went off before the hub accepted off"
    );
    pause().await;
    assert!(rig.hold.is_on());
    let refused = rig.core.hold_calls().iter().filter(|on| !**on).count();
    assert!(refused >= 2, "off is sent again");
    rig.core.off_failures.store(0, Ordering::SeqCst);
    until("the hold is off", || !rig.hold.is_on()).await;
    assert_eq!(rig.core.hold_calls().last(), Some(&false));
}

/// Review of PR #579, P3-4: an "on" that waits while a cancel comes is
/// followed by the "off" of the cancel; no late "on" leaves the hold on.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_late_on_comes_after_a_cancel() {
    let rig = Rig::in_confirm().await;
    *rig.core.default_answer.lock().unwrap() = vec![working("impl")];
    let gate = Arc::new(tokio::sync::Notify::new());
    *rig.core.on_gate.lock().unwrap() = Some(Arc::clone(&gate));
    rig.service.confirm(ConfirmWhen::WhenIdle).await.unwrap();
    until("the first on", || rig.core.hold_calls().contains(&true)).await;
    rig.service.cancel().await.unwrap();
    *rig.core.on_gate.lock().unwrap() = None;
    gate.notify_waiters();
    pause().await;
    assert_eq!(rig.core.hold_calls().last(), Some(&false));
    assert!(!rig.hold.is_on());
    assert_eq!(rig.phase(), UpdatePhase::Idle);
    assert_eq!(rig.source.installs.load(Ordering::SeqCst), 0);
}

// ---------------------------------------------------------------------------
// Remote access (section 7.6, the rows of section 9.2 that name it; issue
// #604): the real handle with the real remote service on 127.0.0.1
// ---------------------------------------------------------------------------

/// The state of the real remote service in a test of section 7.6. Both count
/// as "on" (`RemoteState::On` or `RemoteState::Starting`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RemoteMode {
    On,
    /// A "Turn on" waits in the bind of its endpoint, as on a slow network.
    /// It holds the lock of the changes (`op`) all that time.
    Starting,
}

const REMOTE_MODES: [RemoteMode; 2] = [RemoteMode::On, RemoteMode::Starting];

/// The real remote service of the phone design (`tests/remote_rig/`): its
/// own core with `FakeProvider`, its endpoint on 127.0.0.1, the key store in
/// memory.
struct LiveRemote {
    rig: remote_rig::Rig,
    /// The bind that waits, in [`RemoteMode::Starting`].
    bind: Option<tokio::sync::OwnedMutexGuard<()>>,
    turn_on: Option<tokio::task::JoinHandle<()>>,
}

impl LiveRemote {
    async fn start(mode: RemoteMode) -> Self {
        let rig = remote_rig::Rig::start(remote_rig::Options::default()).await;
        let mut live = Self {
            rig,
            bind: None,
            turn_on: None,
        };
        if mode == RemoteMode::Starting {
            let service = Arc::clone(&live.rig.service);
            service.change(RemoteAccessChange::TurnOff).await.unwrap();
            live.bind = Some(service.hold_bind().unwrap());
            live.turn_on = Some(tokio::spawn({
                let service = Arc::clone(&service);
                async move {
                    // The answer does not count: the test stops the service.
                    let _ = service.change(RemoteAccessChange::TurnOn).await;
                }
            }));
            until("the bind of Turn on waits", || service.binds_waiting() > 0).await;
        }
        let expected = match mode {
            RemoteMode::On => RemoteState::On,
            RemoteMode::Starting => RemoteState::Starting,
        };
        assert_eq!(live.rig.service.state(), expected);
        live
    }

    /// Puts the service into `access`, as `state::start` does: remote access
    /// is then on for the update service.
    fn attach(&self, access: &RemoteHandle) {
        assert!(!RemoteAccess::is_on(access));
        access.attach(Arc::clone(&self.rig.service)).ok().unwrap();
        assert!(RemoteAccess::is_on(access));
    }

    async fn stop(mut self) {
        drop(self.bind.take());
        if let Some(turn_on) = self.turn_on.take() {
            tokio::time::timeout(WAIT, turn_on).await.unwrap().unwrap();
        }
        self.rig.stop().await;
    }
}

/// `Confirm` with this list of the agents that work (section 9.2: the rows
/// "no agent works" and "agents work").
async fn rig_in_confirm_with(list: Vec<WorkingMember>) -> Rig {
    let rig = Rig::with_offer(true).await;
    *rig.core.default_answer.lock().unwrap() = list.clone();
    rig.service.start_update().await.unwrap();
    until("Confirm with the list", || {
        rig.phase()
            == UpdatePhase::Confirm {
                working: list.clone(),
            }
    })
    .await;
    rig
}

/// Row 9 and the row "`Confirm`, remote access on" of section 9.2, with the
/// real handle: "when idle" is refused while remote access is on or
/// starting, with no agent and with agents that work; the hold stays off;
/// "Restart now" still works. With remote access off, "when idle" works.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn when_idle_is_refused_while_the_real_remote_access_is_on_or_starting() {
    for mode in REMOTE_MODES {
        for list in [vec![], vec![working("impl")]] {
            let rig = rig_in_confirm_with(list.clone()).await;
            let live = LiveRemote::start(mode).await;
            live.attach(&rig.remote);
            let events = rig.statuses.lock().unwrap().len();
            assert_eq!(
                rig.service.confirm(ConfirmWhen::WhenIdle).await,
                Err(ServiceError::Invalid(REMOTE_ON_TEXT.to_owned())),
                "{mode:?}, {list:?}"
            );
            // A refusal changes nothing and sends no event.
            assert_eq!(
                rig.phase(),
                UpdatePhase::Confirm {
                    working: list.clone()
                }
            );
            assert_eq!(rig.statuses.lock().unwrap().len(), events);
            assert!(!rig.hold.is_on());
            assert!(!rig.core.hold_calls().contains(&true));
            // "Restart now" (the only other button of the row) works.
            rig.service.confirm(ConfirmWhen::Now).await.unwrap();
            until("the restart", || {
                rig.life.restarts.load(Ordering::SeqCst) == 1
            })
            .await;
            assert_eq!(rig.source.installs.load(Ordering::SeqCst), 1);
            live.stop().await;
        }
    }
}

/// Issue #604, the wiring of `lib.rs` with the mock runtime of Tauri:
/// `UpdateWiring` manages the handle of remote access, and the update
/// service gets that same handle (no stand-in, no second handle), and the
/// ad-hoc fact of the program. A service in the managed handle, on or
/// starting, is on for the rule of section 7.6.
///
/// The mock app has no `plugins.updater`, so its service can never reach
/// `Confirm`: the test reads `remote_is_on`, the value that
/// `confirm(WhenIdle)` reads. The tests above show the refusal with that
/// value.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_app_gives_the_update_service_its_managed_handle_and_the_ad_hoc_fact() {
    for mode in REMOTE_MODES {
        let (builder, wiring) = ai_chatrooms::UpdateWiring::manage(mock_builder());
        let app = builder.build(mock_context(noop_assets())).unwrap();
        wiring.install(&app);
        let service = app.state::<UpdateService>().inner().clone();
        assert!(!service.remote_is_on(), "{mode:?}");
        let status = service.status();
        assert_eq!(
            status.ad_hoc_signature,
            ai_chatrooms::update::signature::ad_hoc_signature_of_this_app()
        );
        if (std::env::consts::OS, std::env::consts::ARCH) == ("macos", "aarch64") {
            // The linker signs the test program ad hoc.
            assert_eq!(status.ad_hoc_signature, Some(true));
        }
        let live = LiveRemote::start(mode).await;
        live.attach(&app.state::<RemoteHandle>());
        assert!(service.remote_is_on(), "{mode:?}");
        live.stop().await;
        assert!(!service.remote_is_on(), "{mode:?}");
    }
}

/// The row "`Confirm`, remote access on" of section 9.2: the status carries
/// the fact "this build has the ad-hoc signature" that the app gives.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_status_carries_the_ad_hoc_fact_of_the_app() {
    let rig = Rig::in_confirm().await;
    assert_eq!(rig.service.status().ad_hoc_signature, Some(true));
    let last = rig.statuses.lock().unwrap().last().cloned().unwrap();
    assert_eq!(last.ad_hoc_signature, Some(true));
}

/// The rule follows the live state of the handle: "when idle" is refused
/// while remote access is on, and accepted after a "Turn off".
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn when_idle_follows_the_state_of_the_real_remote_access() {
    let rig = rig_in_confirm_with(vec![working("impl")]).await;
    let live = LiveRemote::start(RemoteMode::On).await;
    live.attach(&rig.remote);
    assert_eq!(
        rig.service.confirm(ConfirmWhen::WhenIdle).await,
        Err(ServiceError::Invalid(REMOTE_ON_TEXT.to_owned()))
    );
    live.rig
        .service
        .change(RemoteAccessChange::TurnOff)
        .await
        .unwrap();
    assert!(!RemoteAccess::is_on(&rig.remote));
    rig.service.confirm(ConfirmWhen::WhenIdle).await.unwrap();
    until("Waiting", || {
        matches!(rig.phase(), UpdatePhase::Waiting { .. })
    })
    .await;
    rig.service.cancel().await.unwrap();
    until("Idle", || rig.phase() == UpdatePhase::Idle).await;
    live.stop().await;
}

/// Row 11 with the real handle: remote access that goes on (or starting)
/// during `Waiting` gives `Confirm` with an empty list at the end of the
/// work, not `Installing`; the hold goes off. "Restart now" then works.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn real_remote_access_that_goes_on_in_waiting_gives_confirm() {
    for mode in REMOTE_MODES {
        let rig = Rig::in_confirm().await;
        *rig.core.default_answer.lock().unwrap() = vec![working("impl")];
        rig.service.confirm(ConfirmWhen::WhenIdle).await.unwrap();
        until("the hold", || rig.hold.is_on()).await;
        let live = LiveRemote::start(mode).await;
        live.attach(&rig.remote);
        rig.core.default_answer.lock().unwrap().clear();
        until("Confirm", || {
            rig.phase() == UpdatePhase::Confirm { working: vec![] }
        })
        .await;
        until("the hold is off", || !rig.hold.is_on()).await;
        assert_eq!(rig.source.installs.load(Ordering::SeqCst), 0, "{mode:?}");
        assert_eq!(rig.life.restarts.load(Ordering::SeqCst), 0, "{mode:?}");
        // Still no "when idle" while remote access is on.
        assert_eq!(
            rig.service.confirm(ConfirmWhen::WhenIdle).await,
            Err(ServiceError::Invalid(REMOTE_ON_TEXT.to_owned()))
        );
        rig.service.confirm(ConfirmWhen::Now).await.unwrap();
        until("the restart", || {
            rig.life.restarts.load(Ordering::SeqCst) == 1
        })
        .await;
        live.stop().await;
    }
}

/// The real handle as `TauriLife` gives it to [`stop_core_for_update`], with
/// a record of the end of its stop: the time, and if the hub still answered
/// (so `Core::shutdown` had not run yet).
struct ProbeRemote {
    access: RemoteHandle,
    hub: HubHandle,
    log: Log,
}

#[async_trait]
impl RemoteAccess for ProbeRemote {
    fn is_on(&self) -> bool {
        RemoteAccess::is_on(&self.access)
    }

    async fn stop_for_update(&self) {
        let start = Instant::now();
        RemoteAccess::stop_for_update(&self.access).await;
        let in_limit = start.elapsed() < ai_chatrooms::update::REMOTE_STOP_LIMIT;
        let alive = self.hub.set_update_hold(false).await.is_ok();
        push(
            &self.log,
            format!(
                "remote stop, in limit={in_limit}, on={}, hub alive={alive}",
                RemoteAccess::is_on(&self.access)
            ),
        );
    }
}

/// The close code and the reason bytes of a connection that the computer
/// closed.
async fn close_of(connection: &iroh::endpoint::Connection) -> (u64, Vec<u8>) {
    match tokio::time::timeout(WAIT, connection.closed()).await {
        Ok(iroh::endpoint::ConnectionError::ApplicationClosed(close)) => {
            (close.error_code.into_inner(), close.reason.to_vec())
        }
        other => panic!("not closed by the computer: {other:?}"),
    }
}

/// Section 7.2, step 3, and section 7.6 with the real handle: the stop of
/// the core for an update first stops remote access, in its own limit and
/// while the hub still answers; each phone gets the close code `Stopping`
/// with the reason "update". With remote access starting, the "Turn on"
/// holds the lock of the changes: the stop does not wait for it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_stop_for_an_update_stops_the_real_remote_access_before_the_core() {
    for mode in REMOTE_MODES {
        let live = LiveRemote::start(mode).await;
        let access = RemoteHandle::default();
        live.attach(&access);
        let raw = match mode {
            RemoteMode::On => {
                let phone = live.rig.add_phone("Pixel").await;
                Some(live.rig.raw(&phone).await)
            }
            // No endpoint yet: no phone can connect.
            RemoteMode::Starting => None,
        };
        let log: Log = Arc::default();
        let probe = ProbeRemote {
            access: access.clone(),
            hub: live.rig.core.hub().clone(),
            log: Arc::clone(&log),
        };
        stop_core_for_update(&live.rig.core, &probe, StopLimits::default())
            .await
            .unwrap();
        assert_eq!(
            *log.lock().unwrap(),
            vec!["remote stop, in limit=true, on=false, hub alive=true".to_owned()],
            "{mode:?}"
        );
        // `Core::shutdown` ran after it.
        assert!(live.rig.core.hub().set_update_hold(false).await.is_err());
        if let Some(raw) = raw {
            let (code, reason) = close_of(raw.connection()).await;
            assert_eq!(code, u64::from(CloseCode::Stopping.code()));
            assert_eq!(reason, remote_wire::STOPPING_FOR_UPDATE);
            raw.close().await;
        }
        live.stop().await;
    }
}

/// Section 7.2, step 4: a recorded child that still lives gives no install
/// and a restart in the old version, with the record `failed`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_child_that_lives_gives_no_install_and_a_restart() {
    let rig = Rig::in_confirm().await;
    *rig.life.stop_result.lock().unwrap() = Err(StopError::ChildrenAlive { count: 1 });
    rig.service.confirm(ConfirmWhen::Now).await.unwrap();
    until("the restart", || {
        rig.life.restarts.load(Ordering::SeqCst) == 1
    })
    .await;
    assert_eq!(rig.source.installs.load(Ordering::SeqCst), 0);
    let written = record::read(rig.dir()).unwrap();
    assert_eq!(written.step, InstallStep::Failed);
    assert_eq!(
        written.error.as_deref(),
        Some("1 child processes did not stop")
    );
}

/// Review of PR #579, P2-7: the real stop of the core counts a stopped
/// target whose process still lives, and gives `ChildrenAlive`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stopped_child_that_still_lives_stops_the_install() {
    let Some(sleep) = platform::posix_tool("sleep") else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let config = CoreConfig::new(
        "test",
        "0",
        dir.path(),
        Vec::new(),
        Arc::new(Sink::default()) as Arc<dyn EventSink>,
        ProviderOptions::for_fake_providers(BTreeMap::new(), &[]),
    );
    let core = Core::start_with(config).await.unwrap();
    let mut sleeper = std::process::Command::new(sleep).arg("30").spawn().unwrap();
    assert!(
        core.processes()
            .unwrap()
            .record_stop_for_tests(sleeper.id())
    );
    let result = stop_core_for_update(&core, &RemoteHandle::default(), StopLimits::default()).await;
    // The test started this process and holds its handle.
    sleeper.kill().unwrap();
    sleeper.wait().unwrap();
    assert!(
        matches!(result, Err(StopError::ChildrenAlive { count: 1 })),
        "{result:?}"
    );
    assert_eq!(core.processes().unwrap().recorded_alive(), 0);
}

/// Review of PR #579, P2-4: while the install runs, the app holds back an
/// exit that it did not ask for, at most `install_exit_limit`. The restart
/// itself is not held back.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_exit_waits_for_the_end_of_the_install() {
    let rig = Rig::in_confirm().await;
    assert!(!rig.service.holds_exit(), "Confirm holds no exit");
    let (release, gate) = std::sync::mpsc::channel();
    *rig.source.install_gate.lock().unwrap() = Some(gate);
    rig.service.confirm(ConfirmWhen::Now).await.unwrap();
    until("the install", || {
        rig.source.installs.load(Ordering::SeqCst) == 1
    })
    .await;
    assert!(rig.service.holds_exit());
    release.send(()).unwrap();
    until("the restart", || {
        rig.life.restarts.load(Ordering::SeqCst) == 1
    })
    .await;
    assert_eq!(rig.phase(), UpdatePhase::Installing);
    assert!(!rig.service.holds_exit(), "the restart is held back");

    // An install that does not end: the exit waits at most the limit.
    let rig = Rig::with_timing(Timing {
        install_exit_limit: Duration::from_millis(50),
        ..short_timing()
    });
    rig.start().await;
    rig.service.check_now().await.unwrap();
    rig.service.start_update().await.unwrap();
    until("Confirm", || {
        matches!(rig.phase(), UpdatePhase::Confirm { .. })
    })
    .await;
    let (release, gate) = std::sync::mpsc::channel();
    *rig.source.install_gate.lock().unwrap() = Some(gate);
    rig.service.confirm(ConfirmWhen::Now).await.unwrap();
    until("the install", || {
        rig.source.installs.load(Ordering::SeqCst) == 1
    })
    .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(rig.phase(), UpdatePhase::Installing);
    assert!(!rig.service.holds_exit(), "the limit passed");
    release.send(()).unwrap();
}

/// Row 14: a failed install restarts in the old version.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_install_restarts_in_the_old_version() {
    let rig = Rig::in_confirm().await;
    *rig.source.install_result.lock().unwrap() = Err(UpdateError::Install("disk".to_owned()));
    rig.service.confirm(ConfirmWhen::Now).await.unwrap();
    until("the restart", || {
        rig.life.restarts.load(Ordering::SeqCst) == 1
    })
    .await;
    let written = record::read(rig.dir()).unwrap();
    assert_eq!(written.step, InstallStep::Failed);
    assert!(written.error.unwrap().contains("disk"));
}

/// Section 7.2: `PreviousAppNotRestored` gives `Broken` and no restart.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_app_that_could_not_be_put_back_gives_broken_and_no_restart() {
    let rig = Rig::in_confirm().await;
    *rig.source.install_result.lock().unwrap() = Err(UpdateError::PreviousAppNotRestored {
        path: "/the/old/app".to_owned(),
    });
    rig.service.confirm(ConfirmWhen::Now).await.unwrap();
    until("Broken", || {
        matches!(rig.phase(), UpdatePhase::Broken { .. })
    })
    .await;
    pause().await;
    assert_eq!(rig.life.restarts.load(Ordering::SeqCst), 0);
    assert_eq!(
        rig.phase(),
        UpdatePhase::Broken {
            text: BROKEN_TEXT.to_owned(),
            previous_app: Some("/the/old/app".to_owned()),
        }
    );
    assert_eq!(record::read(rig.dir()).unwrap().step, InstallStep::Failed);
}

/// Section 7.2, step 1: a place that changed before the install stops it
/// before the core stops, and the hold goes off.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_place_that_changed_before_the_install_stops_nothing() {
    let rig = Rig::in_confirm().await;
    let shared = UpdateAction::OpenPage {
        reason: OpenPageReason::SharedPlace,
    };
    *rig.place.lock().unwrap() = shared;
    rig.service.confirm(ConfirmWhen::Now).await.unwrap();
    until("Idle", || rig.phase() == UpdatePhase::Idle).await;
    until("the hold is off", || !rig.hold.is_on()).await;
    assert_eq!(rig.service.status().offer.unwrap().action, shared);
    assert!(!rig.log().iter().any(|entry| entry.starts_with("stop_core")));
    assert_eq!(rig.source.installs.load(Ordering::SeqCst), 0);
    assert!(record::read(rig.dir()).is_none());
}

/// Section 7: a step that panics removes the hold and gives `Idle` with an
/// error.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_panic_in_a_step_removes_the_hold() {
    let rig = Rig::in_confirm().await;
    rig.core.panic_on.store(true, Ordering::SeqCst);
    rig.service.confirm(ConfirmWhen::WhenIdle).await.unwrap();
    until("Idle", || rig.phase() == UpdatePhase::Idle).await;
    until("the hold is off", || !rig.hold.is_on()).await;
    assert_eq!(
        rig.service.status().error.as_deref(),
        Some(STEP_STOPPED_TEXT)
    );
    assert_eq!(rig.core.hold_calls().last(), Some(&false));
    assert_eq!(rig.life.restarts.load(Ordering::SeqCst), 0);

    // A panic in a download.
    let rig = Rig::with_offer(true).await;
    rig.source.download_panics.store(true, Ordering::SeqCst);
    rig.service.start_update().await.unwrap();
    until("Idle", || rig.phase() == UpdatePhase::Idle).await;
    assert_eq!(
        rig.service.status().error.as_deref(),
        Some(STEP_STOPPED_TEXT)
    );
    // The service still works.
    rig.source.download_panics.store(false, Ordering::SeqCst);
    rig.service.start_update().await.unwrap();
    until("Confirm", || {
        matches!(rig.phase(), UpdatePhase::Confirm { .. })
    })
    .await;
}

// ---------------------------------------------------------------------------
// The other commands
// ---------------------------------------------------------------------------

/// Review of PR #537: `skip_update` accepts only the version of the offer.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn skip_accepts_only_the_version_of_the_offer() {
    let rig = Rig::new(true, false);
    rig.start().await;
    let core = || Arc::clone(&rig.core) as Arc<dyn UpdateCore>;
    assert!(matches!(
        rig.service.skip(core(), OFFERED.to_owned()).await,
        Err(ServiceError::Invalid(_))
    ));
    rig.service.check_now().await.unwrap();
    assert!(matches!(
        rig.service.skip(core(), "1.0.0".to_owned()).await,
        Err(ServiceError::Invalid(_))
    ));
    assert_eq!(rig.core.settings.lock().unwrap().skipped_version, None);
    rig.service.skip(core(), OFFERED.to_owned()).await.unwrap();
    assert_eq!(
        *rig.core.settings.lock().unwrap(),
        UpdateSettings {
            auto_check: true,
            skipped_version: Some(OFFERED.to_owned()),
        }
    );
    assert!(rig.service.status().offer.unwrap().skipped);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dismiss_clears_the_result_and_the_error() {
    let rig = Rig::new(true, false);
    rig.service.set_last_install(Some(InstallResult::Updated {
        from: "0.1.0".to_owned(),
        to: CURRENT.to_owned(),
    }));
    assert!(rig.service.status().last_install.is_some());
    rig.service.dismiss();
    let status = rig.service.status();
    assert_eq!((status.last_install, status.error), (None, None));
    assert_eq!(rig.statuses.lock().unwrap().len(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn open_release_page_opens_the_constant_url() {
    let rig = Rig::new(false, false);
    rig.service.open_release_page().await.unwrap();
    assert_eq!(
        *rig.opener.0.lock().unwrap(),
        vec![RELEASE_PAGE_URL.to_owned()]
    );
    assert_eq!(rig.source.calls(), 0);
}

/// Section 12.3: with `AICHATROOMS_UPDATE_NOW` the offer downloads and
/// installs with no click.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn update_now_installs_with_no_click() {
    let rig = Rig::new(true, true);
    rig.start().await;
    rig.service.check_now().await.unwrap();
    until("the restart", || {
        rig.life.restarts.load(Ordering::SeqCst) == 1
    })
    .await;
    assert_eq!(rig.source.installs.load(Ordering::SeqCst), 1);
}

/// Without the variable, the end of a download never restarts.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_app_never_restarts_with_no_click() {
    let rig = Rig::in_confirm().await;
    pause().await;
    assert!(matches!(rig.phase(), UpdatePhase::Confirm { .. }));
    assert_eq!(rig.life.restarts.load(Ordering::SeqCst), 0);
    assert!(!rig.hold.is_on());
}

// ---------------------------------------------------------------------------
// `update.json` at the start (sections 7.1 and 7.4)
// ---------------------------------------------------------------------------

/// The review of PR #545 and of PR #579 (P2-5): the hub gets
/// `after_update: true` only at the first start after an install. The test
/// runs `UpdateAtStart`, the same code as `state::start`: two starts after
/// one install, then the complete start.
#[test]
fn after_update_is_true_only_at_the_first_start_after_an_install() {
    let dir = tempfile::tempdir().unwrap();
    // A normal start.
    assert_eq!(
        UpdateAtStart::lock_wait(dir.path(), "0.3.0"),
        Duration::ZERO
    );
    let normal = UpdateAtStart::under_lock(dir.path(), "0.3.0");
    assert_eq!(normal.hub_start(), HubStart::default());
    assert_eq!(normal.result(), None);

    let installed = InstallRecord::installing("0.2.0", "0.3.0", START).with_step(
        InstallStep::Installed,
        None,
        START + 1,
    );
    record::write(dir.path(), &installed).unwrap();

    // The first start: the wait for the lock of the old copy, then
    // `after_update`, the result and the focus.
    assert_eq!(
        UpdateAtStart::lock_wait(dir.path(), "0.3.0"),
        record::LOCK_WAIT_AFTER_UPDATE
    );
    let first = UpdateAtStart::under_lock(dir.path(), "0.3.0");
    assert_eq!(first.hub_start(), HubStart { after_update: true });
    assert!(first.focus_window());
    assert_eq!(
        first.result(),
        Some(InstallResult::Updated {
            from: "0.2.0".to_owned(),
            to: "0.3.0".to_owned(),
        })
    );
    assert!(record::read(dir.path()).unwrap().seen);

    // A crash of the first start before it was complete: the second start
    // still shows the result, but it is a normal start of the hub.
    let second = UpdateAtStart::under_lock(dir.path(), "0.3.0");
    assert_eq!(second.hub_start(), HubStart::default());
    assert!(!second.focus_window());
    assert!(second.result().is_some());

    // The start is complete: the file goes, and the next start is normal.
    second.after_complete_start(dir.path());
    assert!(record::read(dir.path()).is_none());
    let third = UpdateAtStart::under_lock(dir.path(), "0.3.0");
    assert_eq!(third.hub_start(), HubStart::default());
    assert_eq!(third.result(), None);

    // A failed install restarts in the old version: also a first start
    // after an install, with no wait for the lock.
    let failed = installed.with_step(InstallStep::Failed, Some("disk".to_owned()), START + 2);
    record::write(dir.path(), &failed).unwrap();
    assert_eq!(
        UpdateAtStart::lock_wait(dir.path(), "0.2.0"),
        Duration::ZERO
    );
    let after_failure = UpdateAtStart::under_lock(dir.path(), "0.2.0");
    assert_eq!(after_failure.hub_start(), HubStart { after_update: true });
    assert_eq!(
        after_failure.result(),
        Some(InstallResult::Failed {
            from: "0.2.0".to_owned(),
            to: "0.3.0".to_owned(),
            text: "disk".to_owned(),
        })
    );
    after_failure.after_complete_start(dir.path());

    // Review of PR #579, P3-5: the read before the lock deletes no damaged
    // file; the read under the lock does.
    record::write_raw_for_tests(dir.path(), b"{ not json").unwrap();
    assert_eq!(
        UpdateAtStart::lock_wait(dir.path(), "0.3.0"),
        Duration::ZERO
    );
    assert!(record::path(dir.path()).exists());
    let damaged = UpdateAtStart::under_lock(dir.path(), "0.3.0");
    assert_eq!(damaged.result(), None);
    assert!(!record::path(dir.path()).exists());
}

// ---------------------------------------------------------------------------
// The real plugin: the switch off sends no request (acceptance of U5)
// ---------------------------------------------------------------------------

/// A test signing key, made in memory for one test (as in
/// `tests/update_server.rs`). It is never written to disk.
fn test_public_key() -> String {
    let pair =
        minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519).unwrap();
    base64(pair.pk.to_box().unwrap().to_string().as_bytes())
}

fn base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(char::from(TABLE[((n >> (18 - 6 * i)) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn native_package() -> PackageType {
    match std::env::consts::OS {
        "macos" => PackageType::MacApp,
        "windows" => PackageType::WindowsNsis,
        _ => PackageType::AppImage,
    }
}

/// A server on 127.0.0.1 that answers each request with `latest.json` and
/// counts the requests.
async fn counting_server() -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
    let count = Arc::new(AtomicUsize::new(0));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let manifest = json!({
        "version": "0.3.0",
        "notes": "Test notes.",
        "pub_date": "2027-01-15T10:00:00Z",
        "platforms": { manifest_key(native_package()).unwrap(): {
            "url": format!("{base}/package"),
            "signature": "not checked by a check",
        } },
    });
    let app = axum::Router::new().fallback({
        let count = Arc::clone(&count);
        move || {
            let count = Arc::clone(&count);
            let manifest = manifest.clone();
            async move {
                count.fetch_add(1, Ordering::SeqCst);
                axum::Json(manifest)
            }
        }
    });
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (base, count, task)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_switch_off_sends_no_request_to_the_server() {
    let (base, count, server) = counting_server().await;
    let mut context = mock_context(noop_assets());
    context.config_mut().plugins.0.insert(
        "updater".to_owned(),
        json!({
            "pubkey": test_public_key(),
            "endpoints": ["http://127.0.0.1:9/unused.json"],
            "requireSignedVersion": true,
        }),
    );
    context.package_info_mut().version = "0.2.0".parse().unwrap();
    let app = mock_builder().plugin(plugin()).build(context).unwrap();
    let missing = std::env::temp_dir().join("ai-chatrooms-update-service-test-never-made");
    let settings = SourceSettings {
        endpoint: Endpoint::Variable(format!("{base}/latest.json").parse().unwrap()),
        package: native_package(),
        rules: UrlRules::Debug,
        limits: Limits {
            check_timeout: Duration::from_secs(5),
            download_timeout: Duration::from_secs(5),
            max_bytes: 1 << 20,
        },
        executable_path: Some(missing.join("never")),
    };
    let source: Arc<dyn UpdateSource> = Arc::new(PluginSource::new(app.handle().clone(), settings));
    let rig = Rig::with_source(true, false, Some(source));
    rig.core.set_switch(false);
    rig.start().await;
    rig.clock.advance(10_000);
    pause().await;
    rig.clock.advance(7 * HOUR);
    pause().await;
    assert!(rig.service.check_now().await.is_err());
    assert!(rig.service.start_update().await.is_err());
    assert_eq!(
        count.load(Ordering::SeqCst),
        0,
        "a request with the switch off"
    );

    // The control: with the switch on, one check is one request.
    rig.core.set_switch(true);
    rig.service.check_now().await.unwrap();
    assert_eq!(count.load(Ordering::SeqCst), 1);
    assert_eq!(rig.service.status().offer.unwrap().version, "0.3.0");
    server.abort();
}

// ---------------------------------------------------------------------------
// The real core
// ---------------------------------------------------------------------------

const FAKE: &str = "fake";

fn fake_agent(name: &str) -> NewAgent {
    NewAgent {
        about: String::new(),
        name: name.to_owned(),
        role: format!("the {name}"),
        provider: ProviderId::from(FAKE),
        model: None,
        effort: None,
        prompt: format!("The prompt of {name}."),
        is_moderator: false,
        worktree: false,
        permission_preset: PermissionPreset::FullAuto,
        context_policy: None,
        compact_threshold: None,
    }
}

/// Remote access that records if the hub still answered when it stopped:
/// it must stop before `Core::shutdown`.
struct OrderRemote {
    hub: HubHandle,
    log: Log,
}

#[async_trait]
impl RemoteAccess for OrderRemote {
    fn is_on(&self) -> bool {
        true
    }

    async fn stop_for_update(&self) {
        let alive = self.hub.set_update_hold(false).await.is_ok();
        push(&self.log, format!("remote stop, hub alive={alive}"));
    }
}

/// Section 7.2, steps 3 and 4, with the real core: remote access stops
/// before the shutdown, a turn that runs gives its delivery back as
/// `pending` with no counted attempt, and the core then answers the hold
/// with `Stopped`. `Core` as `UpdateCore` reads and writes the switch.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_stop_of_the_real_core_returns_a_running_turn_to_pending() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&repo).unwrap();
    let (provider, fake) = FakeProvider::new(FAKE);
    fake.script_for_text(
        "The prompt of impl.",
        FakeScript {
            turns: vec![FakeTurn::new(vec![FakeStep::Wait("never".into())])],
            ..FakeScript::default()
        },
    );
    let sink = Arc::new(Sink::default());
    let config = CoreConfig::new(
        "test",
        "0",
        &data,
        vec![provider.clone() as Arc<dyn DriverFactory>],
        sink.clone() as Arc<dyn EventSink>,
        ProviderOptions::for_fake_providers(BTreeMap::new(), &[ProviderId::from(FAKE)]),
    );
    let core = Arc::new(Core::start_with(config).await.unwrap());
    fake.hold_core_token(core.weak_token());

    // `Core` as the core of the update service.
    let update_core = Arc::clone(&core) as Arc<dyn UpdateCore>;
    let switch = UpdateSettings {
        auto_check: false,
        skipped_version: Some("0.3.0".to_owned()),
    };
    update_core.save_update_settings(&switch).await.unwrap();
    assert_eq!(update_core.update_settings().await.unwrap(), switch);
    assert_eq!(update_core.data_dir(), Some(data.clone()));
    assert!(update_core.set_update_hold(false).await.unwrap().is_empty());

    let spec = NewRoom {
        full_auto: false,
        name: "update".to_owned(),
        brief: "The brief.".to_owned(),
        repo_path: repo.to_string_lossy().into_owned(),
        agents: vec![fake_agent("impl")],
        base_branch: None,
        settings: RoomSettings::default(),
        moderator: Some(NewModerator {
            name: "moderator".to_owned(),
            settings: ModeratorSettings {
                about: String::new(),
                provider: ProviderId::from(FAKE),
                model: None,
                effort: None,
                prompt: "Keep the order.".to_owned(),
                context_policy: None,
                compact_threshold: None,
            },
        }),
    };
    let snapshot = create_room_with(&core, spec).await.unwrap();
    let room = snapshot.room.id.clone();
    let impl_id = snapshot
        .members
        .iter()
        .find(|member| member.kind == MemberKind::Agent && member.name == "impl")
        .unwrap()
        .id
        .clone();
    let store = core.store().clone();
    eventually(&sink, "impl is idle", async || {
        store.member(&impl_id).await.unwrap().unwrap().status.state == MemberState::Idle
    })
    .await;
    let seq = core
        .hub()
        .post(
            PostOrigin::Human { room: room.clone() },
            MessageDraft {
                to: vec!["impl".to_owned()],
                body: "The work in the turn.".to_owned(),
                kind: None,
                reply_to: None,
                urgent: false,
            },
        )
        .await
        .unwrap()
        .seq;
    eventually(&sink, "the turn runs", async || {
        store
            .supervisor()
            .turns_of(&impl_id)
            .await
            .unwrap()
            .iter()
            .any(|turn| turn.state == TurnState::Running)
    })
    .await;
    // The working list of the hold names the agent.
    let list = update_core.set_update_hold(false).await.unwrap();
    assert!(
        list.iter().any(|member| member.member == "impl"),
        "{list:?}"
    );

    let log: Log = Arc::default();
    let remote = OrderRemote {
        hub: core.hub().clone(),
        log: Arc::clone(&log),
    };
    stop_core_for_update(&core, &remote, StopLimits::default())
        .await
        .unwrap();
    assert_eq!(
        *log.lock().unwrap(),
        vec!["remote stop, hub alive=true".to_owned()]
    );
    assert_eq!(
        update_core.set_update_hold(false).await,
        Err(HoldError::Stopped)
    );
    tokio::time::timeout(WAIT, core.abort())
        .await
        .expect("no task of the core is left after the stop");
    drop(store);

    // The delivery of the turn is `pending` with no counted attempt.
    let store = Store::open(&data.join(DATABASE_FILE)).await.unwrap();
    let delivery = store
        .deliveries(&room, seq)
        .await
        .unwrap()
        .into_iter()
        .find(|delivery| delivery.recipient == impl_id)
        .unwrap();
    assert_eq!(
        (delivery.state, delivery.attempts),
        (DeliveryState::Pending, 0)
    );
    store.close().await;
    assert_eq!(fake.live_tasks(), 0);
    assert_eq!(fake.violations(), Vec::<String>::new());
}

/// Section 4.2: `update://changed` goes out also after `Core::shutdown`,
/// and the status never fails.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_event_goes_out_after_the_shutdown_of_the_core() {
    let dir = tempfile::tempdir().unwrap();
    let sink = Arc::new(Sink::default());
    let config = CoreConfig::new(
        "test",
        "0",
        dir.path(),
        Vec::new(),
        sink as Arc<dyn EventSink>,
        ProviderOptions::for_fake_providers(BTreeMap::new(), &[]),
    );
    let core = Arc::new(Core::start_with(config).await.unwrap());
    let rig = Rig::new(false, false);
    rig.service
        .start(Arc::clone(&core) as Arc<dyn UpdateCore>)
        .await;
    core.shutdown().await;
    let before = rig.statuses.lock().unwrap().len();
    rig.service.dismiss();
    assert_eq!(rig.statuses.lock().unwrap().len(), before + 1);
    assert_eq!(rig.service.status().current_version, CURRENT);
}

/// Section 7.2, step 4, with the app binary as the watchdog: the end of the
/// watchdog stops each open entry, and the manager then counts no live
/// recorded child.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_end_of_the_watchdog_stops_its_open_entries() {
    let Some(sleep) = platform::posix_tool("sleep") else {
        return;
    };
    let mut command = tokio::process::Command::new(&sleep);
    command.arg("60");
    platform::new_process_group(&mut command);
    let mut child = command.spawn().unwrap();
    let identity = platform::facts(child.id().unwrap()).unwrap().identity();

    let link = WatchdogLink::start(Path::new(APP)).unwrap();
    let watchdog = link.pid().unwrap();
    link.send(&WatchdogEntry::Started {
        id: "left".to_owned(),
        target: StopTarget {
            leader: identity,
            pgid: identity.pid,
            recorded_descendants: Vec::new(),
        },
    });
    assert_eq!(link.open_targets().len(), 1);
    let closed = tokio::task::spawn_blocking(move || {
        let ended = link.close_and_wait(Duration::from_secs(10));
        (ended, link)
    })
    .await
    .unwrap();
    assert!(closed.0, "the watchdog did not end");
    assert_eq!(closed.1.pid(), None);
    until("the open entry is stopped", || {
        platform::check(&identity) != IdentityCheck::Same
    })
    .await;
    let _ = child.wait().await;
    assert_ne!(
        platform::facts(watchdog).map(|facts| facts.pid),
        Some(watchdog),
        "the watchdog still runs"
    );

    // The manager: the end of its watchdog, then no live recorded child.
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join(DATABASE_FILE)).await.unwrap();
    let manager = ProcessManager::start(store.process_log(), Path::new(APP))
        .await
        .unwrap();
    assert!(manager.watchdog_pid().is_some());
    manager.end_watchdog(Duration::from_secs(3)).await.unwrap();
    assert_eq!(manager.watchdog_pid(), None);
    assert_eq!(manager.recorded_alive(), 0);
    store.close().await;
}

/// Section 6.4: the process that starts the app again has no
/// `child_processes` row, and a startup sweep leaves it alive. A shell
/// script stands in for the AppImage.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_restart_process_has_no_row_and_outlives_a_sweep() {
    let Some(sleep) = platform::posix_tool("sleep") else {
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    // `/var` on macOS is a link, and `start_app_image` refuses a link in
    // the path.
    let folder = temp.path().canonicalize().unwrap();
    let script = folder.join("stand-in.AppImage");
    let pid_file = folder.join("stand-in.pid");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\necho $$ > '{}'\nexec '{}' 30\n",
            pid_file.display(),
            sleep.display()
        ),
    )
    .unwrap();
    platform::set_mode(&script, 0o700).unwrap();
    match platform::start_app_image(&script) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::Unsupported => {
            println!("skipped: this system starts no AppImage ({error})");
            return;
        }
        Err(error) => panic!("the stand-in did not start: {error}"),
    }
    until("the stand-in writes its pid", || {
        std::fs::read_to_string(&pid_file).is_ok_and(|text| text.ends_with('\n'))
    })
    .await;
    let pid: u32 = std::fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let identity = platform::facts(pid).unwrap().identity();

    let data = tempfile::tempdir().unwrap();
    let store = Store::open(&data.path().join(DATABASE_FILE)).await.unwrap();
    assert!(
        store
            .process_log()
            .open_children()
            .await
            .unwrap()
            .is_empty()
    );
    let manager = ProcessManager::without_watchdog(store.process_log());
    manager.sweep().await;
    pause().await;
    assert_eq!(
        platform::check(&identity),
        IdentityCheck::Same,
        "the sweep stopped the restart process"
    );
    assert!(manager.live_children().is_empty());
    store.close().await;

    // The test started this process and checked its identity.
    assert!(platform::signal(&identity, Signal::Kill));
    until("the stand-in ends", || {
        platform::check(&identity) != IdentityCheck::Same
    })
    .await;
}
