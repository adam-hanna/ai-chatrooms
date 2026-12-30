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
//! - The tests of the real core run `Core::start_with` with `FakeProvider`
//!   agents. The watchdog test runs the app binary as the watchdog. The
//!   restart-process test runs only where `platform::start_app_image` works
//!   (macOS and Linux; Windows answers `Unsupported`, and the test ends
//!   there).

mod common;

use std::collections::{BTreeMap, VecDeque};
use std::io::Cursor;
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
use ai_chatrooms::hub::{HubHandle, PostOrigin};
use ai_chatrooms::model::{
    DeliveryState, MemberKind, MemberState, MessageDraft, ModeratorSettings, NewAgent,
    NewModerator, NewRoom, PermissionPreset, ProviderId, RoomSettings, TurnState, UpdateSettings,
};
use ai_chatrooms::process::platform::{self, IdentityCheck};
use ai_chatrooms::process::watchdog::{WatchdogEntry, WatchdogLink};
use ai_chatrooms::process::{ProcessManager, Signal, StopTarget};
use ai_chatrooms::state::{Core, CoreConfig, StopLimits, UpdateHold, stop_core_for_update};
use ai_chatrooms::store::{DATABASE_FILE, Store};
use ai_chatrooms::update::place::PackageType;
use ai_chatrooms::update::record::{self, InstallRecord, InstallStep};
use ai_chatrooms::update::source::{
    Endpoint, Limits, PluginSource, SourceSettings, UrlRules, manifest_key, plugin,
};
use ai_chatrooms::update::{
    AppLife, BROKEN_TEXT, BUSY_TEXT, ConfirmWhen, HoldError, InstallResult, NOT_CONFIGURED_TEXT,
    OpenPageReason, OpenUrl, Package, PlaceFacts, ProgressFn, RELEASE_PAGE_URL, REMOTE_ON_TEXT,
    Release, RemoteAccess, STEP_STOPPED_TEXT, SWITCH_OFF_TEXT, ServiceError, ServiceParts,
    StopError, Timing, UpdateAction, UpdateCore, UpdateError, UpdatePhase, UpdateService,
    UpdateSource, UpdateStatus, UpdateSystem, WorkingMember,
};
use async_trait::async_trait;
use common::{Sink, WAIT, eventually};
use serde_json::json;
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
        self.install_result.lock().unwrap().clone()
    }
}

/// A life that records the stop and the restart. The stop also records the
/// step of `update.json` and the hold at that time.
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
        self.restarts.fetch_add(1, Ordering::SeqCst);
        push(&self.log, "restart");
    }
}

/// A core with a switch in memory and a hub that answers from a script.
struct FakeCore {
    log: Log,
    dir: PathBuf,
    settings: Mutex<UpdateSettings>,
    /// The answers of the next calls of the hold, in order. With none left,
    /// each call answers `default_answer`.
    answers: Mutex<VecDeque<Result<Vec<WorkingMember>, HoldError>>>,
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
        if !on
            && self
                .off_failures
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                    left.checked_sub(1)
                })
                .is_ok()
        {
            return Err(HoldError::Failed("an expected test failure".to_owned()));
        }
        if let Some(answer) = self.answers.lock().unwrap().pop_front() {
            return answer;
        }
        Ok(self.default_answer.lock().unwrap().clone())
    }

    fn data_dir(&self) -> Option<PathBuf> {
        Some(self.dir.clone())
    }
}

#[derive(Default)]
struct FakeRemote {
    on: AtomicBool,
}

#[async_trait]
impl RemoteAccess for FakeRemote {
    fn is_on(&self) -> bool {
        self.on.load(Ordering::SeqCst)
    }

    async fn stop_for_update(&self) {}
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
    }
}

/// The service with its fakes.
struct Rig {
    service: UpdateService,
    source: Arc<FakeSource>,
    life: Arc<FakeLife>,
    core: Arc<FakeCore>,
    remote: Arc<FakeRemote>,
    opener: Arc<KeepUrl>,
    place: Arc<Mutex<UpdateAction>>,
    statuses: Arc<Mutex<Vec<UpdateStatus>>>,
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
            default_answer: Mutex::default(),
            calls: Mutex::default(),
            off_failures: AtomicUsize::new(0),
            panic_on: AtomicBool::new(false),
        });
        let remote = Arc::new(FakeRemote::default());
        let opener = Arc::new(KeepUrl::default());
        let place = Arc::new(Mutex::new(UpdateAction::Install));
        let statuses: Arc<Mutex<Vec<UpdateStatus>>> = Arc::default();
        let clock = Arc::new(ManualClock::new(START));
        let service = UpdateService::new(ServiceParts {
            current_version: CURRENT.to_owned(),
            configured,
            source: real.unwrap_or_else(|| Arc::clone(&source) as Arc<dyn UpdateSource>),
            life: Arc::clone(&life) as Arc<dyn AppLife>,
            remote: Arc::clone(&remote) as Arc<dyn RemoteAccess>,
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
                Arc::new(move |status| statuses.lock().unwrap().push(status.clone()))
            },
            timing: short_timing(),
            update_now,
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
    until("the first check", || {
        rig.source.checks.load(Ordering::SeqCst) == 1
    })
    .await;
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
    until("the first check", || {
        rig.source.checks.load(Ordering::SeqCst) == 1
    })
    .await;
    let check = rig.service.status().last_check.unwrap();
    assert_eq!(check.at, START + 10_000);
    assert!(check.ok);

    // A computer that slept: the clock jumps 5 hours, then 1 more.
    rig.clock.advance(5 * HOUR);
    pause().await;
    assert_eq!(rig.source.checks.load(Ordering::SeqCst), 1);
    rig.clock.advance(HOUR);
    until("the second check", || {
        rig.source.checks.load(Ordering::SeqCst) == 2
    })
    .await;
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
    rig.core
        .answers
        .lock()
        .unwrap()
        .push_back(Ok(vec![working("impl")]));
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

    let rig = Rig::with_offer(true).await;
    rig.core
        .answers
        .lock()
        .unwrap()
        .push_back(Err(HoldError::Failed("a failed read".to_owned())));
    rig.service.start_update().await.unwrap();
    until("Confirm", || {
        matches!(rig.phase(), UpdatePhase::Confirm { .. })
    })
    .await;
    assert_eq!(rig.phase(), UpdatePhase::Confirm { working: vec![] });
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
    {
        let mut answers = rig.core.answers.lock().unwrap();
        // The list at the end of the download.
        answers.push_back(Ok(vec![working("impl")]));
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
    let (first_empty, second_empty) = (on[3], on[4]);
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
    rig.service.cancel().await.unwrap();
    assert_eq!(rig.phase(), UpdatePhase::Idle);
    assert!(!rig.hold.is_on());
    assert_eq!(rig.core.hold_calls().last(), Some(&false));
    let count = rig.core.hold_calls().len();
    pause().await;
    assert_eq!(rig.core.hold_calls().len(), count, "the wait still asks");
    assert_eq!(rig.source.installs.load(Ordering::SeqCst), 0);
    assert_eq!(rig.life.restarts.load(Ordering::SeqCst), 0);
    assert!(rig.service.confirm(ConfirmWhen::Now).await.is_err());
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

/// Section 7.6: with remote access on, "when idle" is refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn with_remote_access_on_when_idle_is_refused() {
    let rig = Rig::in_confirm().await;
    rig.remote.on.store(true, Ordering::SeqCst);
    assert_eq!(
        rig.service.confirm(ConfirmWhen::WhenIdle).await,
        Err(ServiceError::Invalid(REMOTE_ON_TEXT.to_owned()))
    );
    assert!(matches!(rig.phase(), UpdatePhase::Confirm { .. }));
    assert!(!rig.hold.is_on());
}

/// Row 11 with remote access on: the end of the work gives `Confirm` with
/// an empty list, and the hold goes off.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn remote_access_that_goes_on_in_waiting_gives_confirm() {
    let rig = Rig::in_confirm().await;
    *rig.core.default_answer.lock().unwrap() = vec![working("impl")];
    rig.service.confirm(ConfirmWhen::WhenIdle).await.unwrap();
    until("the hold", || rig.hold.is_on()).await;
    rig.remote.on.store(true, Ordering::SeqCst);
    rig.core.default_answer.lock().unwrap().clear();
    until("Confirm", || {
        rig.phase() == UpdatePhase::Confirm { working: vec![] }
    })
    .await;
    until("the hold is off", || !rig.hold.is_on()).await;
    assert_eq!(rig.source.installs.load(Ordering::SeqCst), 0);
    assert_eq!(rig.life.restarts.load(Ordering::SeqCst), 0);
    // "Restart now" still works.
    rig.service.confirm(ConfirmWhen::Now).await.unwrap();
    until("the restart", || {
        rig.life.restarts.load(Ordering::SeqCst) == 1
    })
    .await;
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

/// The review of PR #545: the hub gets `after_update: true` only at the
/// first start after an install. `state::start` reads the record, marks it
/// seen before the database opens, and deletes it when the start is
/// complete; this test runs the same steps.
#[test]
fn after_update_is_true_only_at_the_first_start_after_an_install() {
    let dir = tempfile::tempdir().unwrap();
    // A normal start.
    assert!(!record::start_facts(record::read(dir.path()).as_ref(), "0.3.0").after_update);

    let installed = InstallRecord::installing("0.2.0", "0.3.0", START).with_step(
        InstallStep::Installed,
        None,
        START + 1,
    );
    record::write(dir.path(), &installed).unwrap();

    // The first start: `after_update`, the result, and the wait for the
    // lock of the old copy.
    let first = record::read(dir.path()).unwrap();
    let facts = record::start_facts(Some(&first), "0.3.0");
    assert!(facts.after_update);
    assert!(facts.wait_for_lock);
    assert_eq!(
        facts.result,
        Some(InstallResult::Updated {
            from: "0.2.0".to_owned(),
            to: "0.3.0".to_owned(),
        })
    );
    record::mark_seen(dir.path(), &first);

    // A crash of the first start before it was complete: the second start
    // still shows the result, but it is a normal start of the hub.
    let second = record::read(dir.path()).unwrap();
    let facts = record::start_facts(Some(&second), "0.3.0");
    assert!(!facts.after_update);
    assert!(facts.result.is_some());

    // The start is complete: the file goes.
    record::delete(dir.path());
    assert!(record::read(dir.path()).is_none());

    // A failed install restarts in the old version: also a first start
    // after an install.
    let failed = installed.with_step(InstallStep::Failed, Some("disk".to_owned()), START + 2);
    record::write(dir.path(), &failed).unwrap();
    let facts = record::start_facts(record::read(dir.path()).as_ref(), "0.2.0");
    assert!(facts.after_update);
    assert!(!facts.wait_for_lock);
    assert_eq!(
        facts.result,
        Some(InstallResult::Failed {
            from: "0.2.0".to_owned(),
            to: "0.3.0".to_owned(),
            text: "disk".to_owned(),
        })
    );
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
