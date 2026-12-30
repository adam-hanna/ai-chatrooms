//! The tests of `background/` with a fake of each call of the OS: no test
//! makes a tray icon, a login entry, a sleep lock or a panel of the machine
//! (phone issue 2.3, acceptance).

use std::sync::atomic::AtomicUsize;

use aichatrooms_remote::view::Reason;

use super::autostart::tests::FakeLoginItem;
use super::awake::tests::Recorder;
use super::*;

// ---------------------------------------------------------------------------
// Fakes

/// A check that runs inside `hide` and `minimize`.
type AwayHook = Box<dyn Fn() + Send + Sync>;

#[derive(Default)]
struct FakeWindow {
    shown: Mutex<bool>,
    calls: Mutex<Vec<&'static str>>,
    on_away: Mutex<Option<AwayHook>>,
}

impl FakeWindow {
    fn calls(&self) -> Vec<&'static str> {
        self.calls.lock().unwrap().clone()
    }
}

impl WindowOs for FakeWindow {
    fn shown(&self) -> bool {
        *self.shown.lock().unwrap()
    }

    fn show(&self) {
        self.calls.lock().unwrap().push("show");
        *self.shown.lock().unwrap() = true;
    }

    fn hide(&self) {
        self.calls.lock().unwrap().push("hide");
        *self.shown.lock().unwrap() = false;
        if let Some(hook) = self.on_away.lock().unwrap().as_ref() {
            hook();
        }
    }

    fn minimize(&self) {
        self.calls.lock().unwrap().push("minimize");
        *self.shown.lock().unwrap() = false;
        if let Some(hook) = self.on_away.lock().unwrap().as_ref() {
            hook();
        }
    }
}

#[derive(Default)]
struct FakeTray {
    fail: bool,
    /// A panic at this count of shows: a fault of a library of the OS.
    panic_at: Option<usize>,
    shows: Mutex<Vec<TrayView>>,
    removes: AtomicUsize,
}

impl TrayOs for FakeTray {
    fn show(&self, view: &TrayView) -> Result<(), String> {
        let count = {
            let mut shows = self.shows.lock().unwrap();
            shows.push(view.clone());
            shows.len()
        };
        assert_ne!(Some(count), self.panic_at, "a fault of the tray library");
        if self.fail {
            Err("no tray".to_owned())
        } else {
            Ok(())
        }
    }

    fn remove(&self) {
        self.removes.fetch_add(1, Ordering::SeqCst);
    }
}

#[derive(Default)]
struct FakePanels {
    answer: bool,
    asked: Mutex<Vec<String>>,
    told: Mutex<Vec<String>>,
}

impl Panels for FakePanels {
    fn ask_quit(&self, text: &str) -> bool {
        self.asked.lock().unwrap().push(text.to_owned());
        self.answer
    }

    fn tell(&self, text: &str) {
        self.told.lock().unwrap().push(text.to_owned());
    }
}

struct FakeApp {
    remote: Mutex<RemoteSeen>,
    off_marked: Mutex<Option<bool>>,
    mark_reads: AtomicUsize,
    /// Each moment of the loop reads the remote state one time first.
    remote_reads: AtomicUsize,
    rooms: Mutex<Result<usize, String>>,
    /// The read of the agents never ends.
    rooms_hang: bool,
    holds_exit: bool,
    data_dir: Option<PathBuf>,
    calls: Mutex<Vec<&'static str>>,
    /// The turn off waits until the test lets it go.
    turn_off_gate: tokio::sync::Semaphore,
}

impl FakeApp {
    fn new(remote: RemoteSeen) -> Self {
        Self {
            remote: Mutex::new(remote),
            off_marked: Mutex::new(Some(false)),
            mark_reads: AtomicUsize::new(0),
            remote_reads: AtomicUsize::new(0),
            rooms: Mutex::new(Ok(0)),
            rooms_hang: false,
            holds_exit: false,
            data_dir: None,
            calls: Mutex::new(Vec::new()),
            turn_off_gate: tokio::sync::Semaphore::new(1000),
        }
    }

    fn calls(&self) -> Vec<&'static str> {
        self.calls.lock().unwrap().clone()
    }

    fn mark_reads(&self) -> usize {
        self.mark_reads.load(Ordering::SeqCst)
    }

    fn remote_reads(&self) -> usize {
        self.remote_reads.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl AppParts for FakeApp {
    fn product(&self) -> String {
        "AI Chatrooms".to_owned()
    }

    fn remote(&self) -> RemoteSeen {
        self.remote_reads.fetch_add(1, Ordering::SeqCst);
        self.remote.lock().unwrap().clone()
    }

    fn update_hold(&self) -> bool {
        false
    }

    fn off_marked(&self) -> Option<bool> {
        self.mark_reads.fetch_add(1, Ordering::SeqCst);
        *self.off_marked.lock().unwrap()
    }

    fn holds_exit(&self) -> bool {
        self.holds_exit
    }

    async fn rooms_with_work(&self) -> Result<usize, String> {
        if self.rooms_hang {
            std::future::pending::<()>().await;
        }
        self.rooms.lock().unwrap().clone()
    }

    async fn stop_remote(&self) {
        self.calls.lock().unwrap().push("stop_remote");
    }

    async fn turn_off(&self) {
        self.calls.lock().unwrap().push("turn_off");
        let _permit = self.turn_off_gate.acquire().await.unwrap();
    }

    fn cancel_pairing(&self) {
        self.calls.lock().unwrap().push("cancel_pairing");
    }

    fn exit(&self) {
        self.calls.lock().unwrap().push("exit");
    }

    fn data_dir(&self) -> Option<PathBuf> {
        self.data_dir.clone()
    }
}

struct Rig {
    background: Arc<Background>,
    window: Arc<FakeWindow>,
    tray: Arc<FakeTray>,
    login: FakeLoginItem,
    awake: Recorder,
    panels: Arc<FakePanels>,
    app: Arc<FakeApp>,
    start: Instant,
}

struct RigOptions {
    os: &'static str,
    remote: RemoteSeen,
    tray_fails: bool,
    tray_panics_at: Option<usize>,
    rooms_hang: bool,
    answer: bool,
    holds_exit: bool,
    data_dir: Option<PathBuf>,
    hidden: bool,
}

impl Default for RigOptions {
    fn default() -> Self {
        Self {
            os: "macos",
            remote: RemoteSeen::NotYet,
            tray_fails: false,
            tray_panics_at: None,
            rooms_hang: false,
            answer: true,
            holds_exit: false,
            data_dir: None,
            hidden: false,
        }
    }
}

fn rig(options: RigOptions) -> Rig {
    let window = Arc::new(FakeWindow::default());
    *window.shown.lock().unwrap() = !options.hidden;
    let tray = Arc::new(FakeTray {
        fail: options.tray_fails,
        panic_at: options.tray_panics_at,
        ..FakeTray::default()
    });
    let login = FakeLoginItem::default();
    let awake = Recorder::default();
    let panels = Arc::new(FakePanels {
        answer: options.answer,
        ..FakePanels::default()
    });
    let mut app = FakeApp::new(options.remote);
    app.holds_exit = options.holds_exit;
    app.rooms_hang = options.rooms_hang;
    app.data_dir = options.data_dir;
    let app = Arc::new(app);
    let start = Instant::now();
    let os = Os {
        os: options.os,
        window: Arc::clone(&window) as Arc<dyn WindowOs>,
        tray: Arc::clone(&tray) as Arc<dyn TrayOs>,
        login: Arc::new(login.clone()),
        awake: Awake::new(Box::new(awake.clone())),
        panels: Arc::clone(&panels) as Arc<dyn Panels>,
        app: Arc::clone(&app) as Arc<dyn AppParts>,
    };
    let hidden = options
        .hidden
        .then(|| (start, close::away_mode(options.os, false)));
    Rig {
        background: Arc::new(Background::new(os, hidden)),
        window,
        tray,
        login,
        awake,
        panels,
        app,
        start,
    }
}

fn view(state: RemoteState) -> RemoteSeen {
    RemoteSeen::View {
        state,
        start_at_login: false,
        stay_awake: StayAwake::WhileAgentsWork,
        phones: 0,
    }
}

fn view_with(state: RemoteState, start_at_login: bool, stay_awake: StayAwake) -> RemoteSeen {
    RemoteSeen::View {
        state,
        start_at_login,
        stay_awake,
        phones: 0,
    }
}

fn failed(reason: Reason) -> RemoteSeen {
    view(RemoteState::Failed { reason })
}

impl Rig {
    fn set_remote(&self, remote: RemoteSeen) {
        *self.app.remote.lock().unwrap() = remote;
    }

    /// The facts of one moment, `after` the start, in the order of the loop.
    fn facts_at(&self, after: Duration, core: CorePhase, agents_work: Option<bool>) -> Facts {
        Facts {
            now: self.start + after,
            closes: self.background.engine().closes(),
            core,
            remote: self.app.remote(),
            off_marked: self.app.off_marked().unwrap_or(false),
            window_shown: self.window.shown(),
            agents_work,
            update_hold: false,
        }
    }

    /// One moment, `after` the start, with the remote state of the app.
    fn step_at(&self, after: Duration, core: CorePhase, agents_work: Option<bool>) {
        let facts = self.facts_at(after, core, agents_work);
        self.background.step(&facts);
    }

    fn step(&self) {
        self.step_at(Duration::from_secs(1), CorePhase::Ready, None);
    }

    fn login_calls(&self) -> Vec<&'static str> {
        self.login.calls.lock().unwrap().clone()
    }

    fn tray_shows(&self) -> Vec<TrayView> {
        self.tray.shows.lock().unwrap().clone()
    }
}

fn wait_until(what: &str, check: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !check() {
        assert!(Instant::now() < deadline, "no {what} in time");
        std::thread::sleep(Duration::from_millis(5));
    }
}

// ---------------------------------------------------------------------------
// The table of section 13.1

/// Row "Off", column "Close of the window": the close ends the app, as
/// today. No tray, no panel.
#[test]
fn row_off_close_ends_the_app() {
    for remote in [
        RemoteSeen::NotYet,
        RemoteSeen::Closed,
        view(RemoteState::Off),
        failed(Reason::KeyStoreLocked),
    ] {
        let rig = rig(RigOptions {
            remote: remote.clone(),
            ..RigOptions::default()
        });
        rig.step();
        assert_eq!(
            rig.background.close_requested(),
            CloseAction::Close,
            "{remote:?}"
        );
        assert!(rig.window.calls().is_empty(), "{remote:?}");
        assert!(rig.tray_shows().is_empty(), "{remote:?}");
        assert!(rig.app.calls().is_empty(), "{remote:?}");
    }
}

/// Issue #599: a close that puts the window away (hide or minimize) ends
/// the live pairing, so that no pairing code stays live with nobody to see
/// it. The settings page stays mounted, so its own "Cancel" does not run.
#[test]
fn a_close_that_puts_the_window_away_ends_the_pairing() {
    for os in ["macos", "windows", "linux"] {
        let rig = rig(RigOptions {
            os,
            remote: view(RemoteState::On),
            ..RigOptions::default()
        });
        rig.step();
        assert_eq!(rig.background.close_requested(), CloseAction::Hide);
        assert_eq!(rig.app.calls(), ["cancel_pairing"], "{os}");
    }
}

/// Row "On", column "Close of the window": the window hides, the app runs
/// on with its tray, and the first close shows the panel once.
#[test]
fn row_on_close_hides_the_window_and_tells_the_first_time() {
    let dir = tempfile::tempdir().unwrap();
    let mut rigs = Vec::new();
    for state in [RemoteState::On, RemoteState::Starting, RemoteState::On] {
        let rig = rig(RigOptions {
            remote: view(state.clone()),
            data_dir: Some(dir.path().to_path_buf()),
            ..RigOptions::default()
        });
        rig.step();
        assert_eq!(rig.background.close_requested(), CloseAction::Hide);
        assert_eq!(rig.window.calls(), ["hide"], "{state:?}");
        // The tray shows while remote access is on.
        rig.step();
        assert!(rig.tray_shows().last().is_some(), "{state:?}");
        assert!(rig.window.calls().iter().all(|call| *call == "hide"));
        // Each close waits for the panel task of the one before it.
        wait_until("the mark of the panel", || {
            dir.path().join(close::CLOSE_TOLD_FILE).exists()
        });
        rigs.push(rig);
    }
    // The first close wrote the mark, then told: wait for its panel. The
    // later closes found the mark before their panel.
    wait_until("the panel of the first close", || {
        rigs[0].panels.told.lock().unwrap().len() == 1
    });
    std::thread::sleep(Duration::from_millis(50));
    // One panel over the three closes of the same data directory.
    let told: usize = rigs
        .iter()
        .map(|rig| rig.panels.told.lock().unwrap().len())
        .sum();
    assert_eq!(told, 1);
    assert_eq!(rigs[0].panels.told.lock().unwrap().len(), 1);
}

#[test]
fn the_first_close_tells_the_way_to_quit() {
    let dir = tempfile::tempdir().unwrap();
    let rig = rig(RigOptions {
        remote: view(RemoteState::On),
        data_dir: Some(dir.path().to_path_buf()),
        ..RigOptions::default()
    });
    assert_eq!(rig.background.close_requested(), CloseAction::Hide);
    wait_until("panel", || !rig.panels.told.lock().unwrap().is_empty());
    assert_eq!(
        *rig.panels.told.lock().unwrap(),
        [close::first_close_text("AI Chatrooms", "macos")]
    );
}

/// Row "On" on Linux, and with a tray that cannot be made: the close only
/// minimizes (section 13.1).
#[test]
fn row_on_close_minimizes_on_linux_and_with_no_tray() {
    let linux = rig(RigOptions {
        os: "linux",
        remote: view(RemoteState::On),
        ..RigOptions::default()
    });
    assert_eq!(linux.background.close_requested(), CloseAction::Hide);
    assert_eq!(linux.window.calls(), ["minimize"]);

    let no_tray = rig(RigOptions {
        remote: view(RemoteState::On),
        tray_fails: true,
        ..RigOptions::default()
    });
    no_tray.step();
    assert_eq!(no_tray.tray_shows().len(), 1, "one try to make the tray");
    assert_eq!(no_tray.background.close_requested(), CloseAction::Hide);
    assert_eq!(no_tray.window.calls(), ["minimize"]);
    // No second try, and no tray.
    no_tray.step();
    assert_eq!(no_tray.tray_shows().len(), 1);
}

/// A window that hid before the tray failed has no way back: it minimizes.
#[test]
fn a_hidden_window_minimizes_when_the_tray_fails() {
    let rig = rig(RigOptions {
        remote: view(RemoteState::On),
        tray_fails: true,
        ..RigOptions::default()
    });
    assert_eq!(rig.background.close_requested(), CloseAction::Hide);
    assert_eq!(rig.window.calls(), ["hide"]);
    rig.step(); // the tray fails
    rig.step(); // the window minimizes
    assert_eq!(rig.window.calls(), ["hide", "show", "minimize"]);
}

/// Column "Quit", both rows: the tray's Quit ends the app. With no agent at
/// work it asks nothing. It stops remote access (no "Turn off"), then exits.
#[tokio::test]
async fn quit_with_no_work_stops_remote_access_and_exits() {
    for remote in [view(RemoteState::Off), view(RemoteState::On)] {
        let rig = rig(RigOptions {
            remote,
            ..RigOptions::default()
        });
        rig.background.quit_now().await;
        assert!(rig.panels.asked.lock().unwrap().is_empty());
        assert_eq!(rig.app.calls(), ["stop_remote", "exit"]);
        assert!(!rig.app.calls().contains(&"turn_off"));
    }
}

/// "Quit while agents work asks first" (section 13.1).
#[tokio::test]
async fn quit_while_agents_work_asks_first() {
    let rig = rig(RigOptions {
        remote: view(RemoteState::On),
        answer: false,
        ..RigOptions::default()
    });
    *rig.app.rooms.lock().unwrap() = Ok(2);
    rig.background.quit_now().await;
    assert_eq!(
        *rig.panels.asked.lock().unwrap(),
        ["Agents work in 2 rooms. If you quit, their turns stop."]
    );
    // "Cancel": the app runs on, and a later Quit can ask again.
    assert!(rig.app.calls().is_empty());
    assert!(!rig.background.engine().ending());
    assert!(!rig.background.quitting.load(Ordering::SeqCst));

    let yes = self::rig(RigOptions {
        remote: view(RemoteState::On),
        answer: true,
        ..RigOptions::default()
    });
    *yes.app.rooms.lock().unwrap() = Ok(1);
    yes.background.quit_now().await;
    assert_eq!(yes.panels.asked.lock().unwrap().len(), 1);
    assert_eq!(yes.app.calls(), ["stop_remote", "exit"]);
}

/// A read of the agents that takes longer than its limit asks: it never
/// counts as "no work".
#[tokio::test(start_paused = true)]
async fn quit_asks_when_the_read_of_the_agents_takes_too_long() {
    let rig = rig(RigOptions {
        answer: false,
        rooms_hang: true,
        ..RigOptions::default()
    });
    rig.background.quit_now().await;
    assert_eq!(*rig.panels.asked.lock().unwrap(), [tray::QUIT_UNKNOWN_TEXT]);
    assert!(rig.app.calls().is_empty(), "Cancel: no stop and no exit");
}

/// A list of the agents that cannot be read: the quit asks.
#[tokio::test]
async fn quit_asks_when_the_list_of_the_agents_cannot_be_read() {
    let rig = rig(RigOptions {
        answer: false,
        ..RigOptions::default()
    });
    *rig.app.rooms.lock().unwrap() = Err("the core is not ready".to_owned());
    rig.background.quit_now().await;
    assert_eq!(*rig.panels.asked.lock().unwrap(), [tray::QUIT_UNKNOWN_TEXT]);
    assert!(rig.app.calls().is_empty());
}

/// While the updater installs, the exit is held: the quit asks for it but
/// does not stop remote access.
#[tokio::test]
async fn quit_during_an_install_keeps_remote_access() {
    let rig = rig(RigOptions {
        remote: view(RemoteState::On),
        holds_exit: true,
        ..RigOptions::default()
    });
    rig.background.quit_now().await;
    assert_eq!(rig.app.calls(), ["exit"]);
    assert!(!rig.background.engine().ending());
}

/// After a quit, the module acts no more: the stop of remote access does
/// not show the window, change the login item, or keep the sleep lock.
#[tokio::test]
async fn a_quit_keeps_the_login_item_and_releases_the_lock() {
    let rig = rig(RigOptions {
        remote: view_with(RemoteState::On, true, StayAwake::WhileRemoteAccessIsOn),
        ..RigOptions::default()
    });
    assert_eq!(rig.background.close_requested(), CloseAction::Hide);
    rig.step();
    assert!(*rig.login.enabled.lock().unwrap());
    rig.awake.wait_for(1);
    rig.background.quit_now().await;
    // The stop closes the place of the service.
    rig.set_remote(RemoteSeen::Closed);
    rig.step();
    assert!(
        *rig.login.enabled.lock().unwrap(),
        "remote access comes back at the next start as the user left it"
    );
    assert_eq!(rig.window.calls(), ["hide"], "no window during the quit");
    assert_eq!(rig.awake.wait_for(2)[..2], ["take", "release"]);
}

/// A quit can be asked two times: the second click does nothing.
#[tokio::test]
async fn a_second_quit_while_one_runs_does_nothing() {
    let rig = rig(RigOptions::default());
    rig.background.quitting.store(true, Ordering::SeqCst);
    rig.background.quit();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(rig.app.calls().is_empty());
}

// ---------------------------------------------------------------------------
// The window opens again

/// Section 13.1: "When it turns off with a hidden window, the window opens
/// again." Also a turn off from a phone, a failed start of remote access,
/// and a stop of the service.
#[test]
fn the_window_opens_again_when_remote_access_ends() {
    for after in [
        view(RemoteState::Off),
        failed(Reason::EndpointFailed),
        RemoteSeen::Closed,
    ] {
        let rig = rig(RigOptions {
            remote: view(RemoteState::On),
            ..RigOptions::default()
        });
        rig.background.close_requested();
        rig.step();
        assert_eq!(rig.window.calls(), ["hide"]);
        rig.set_remote(after.clone());
        rig.step();
        assert_eq!(rig.window.calls(), ["hide", "show"], "{after:?}");
        // The tray goes with remote access.
        assert_eq!(rig.tray.removes.load(Ordering::SeqCst), 1, "{after:?}");
        rig.step();
        assert_eq!(rig.window.calls(), ["hide", "show"], "one show");
    }
}

/// "Open" of the tray and the icon in the Dock show the window; then a turn
/// off does not show it again.
#[test]
fn open_shows_the_window() {
    let rig = rig(RigOptions {
        remote: view(RemoteState::On),
        ..RigOptions::default()
    });
    rig.background.close_requested();
    rig.background.show_window();
    assert_eq!(rig.window.calls(), ["hide", "show"]);
    rig.set_remote(view(RemoteState::Off));
    rig.step();
    assert_eq!(rig.window.calls(), ["hide", "show"]);
}

// ---------------------------------------------------------------------------
// The argument --hidden

/// A start with `--hidden` keeps the window away while the core starts and
/// while remote access starts or is on. The tray shows in the wait, so the
/// app has a sign.
#[test]
fn a_hidden_start_stays_away_while_remote_access_is_on() {
    let rig = rig(RigOptions {
        hidden: true,
        ..RigOptions::default()
    });
    rig.step_at(Duration::from_secs(1), CorePhase::Starting, None);
    assert!(rig.window.calls().is_empty());
    assert_eq!(
        rig.tray_shows().last(),
        Some(&TrayView {
            phones: 0,
            can_turn_off: false
        })
    );
    rig.step_at(Duration::from_secs(2), CorePhase::Ready, None);
    rig.set_remote(view(RemoteState::Starting));
    rig.step_at(Duration::from_secs(3), CorePhase::Ready, None);
    rig.set_remote(view(RemoteState::On));
    rig.step_at(Duration::from_secs(4), CorePhase::Ready, None);
    rig.step_at(close::START_LIMIT * 2, CorePhase::Ready, None);
    assert!(rig.window.calls().is_empty(), "the window stays away");
    // A later turn off shows it (section 13.1).
    rig.set_remote(view(RemoteState::Off));
    rig.step_at(close::START_LIMIT * 3, CorePhase::Ready, None);
    assert_eq!(rig.window.calls(), ["show"]);
}

/// The window shows when a hidden start fails: the core, the key store, the
/// endpoint, the mark "off", a closed place, or the limit of the start.
#[test]
fn a_failed_hidden_start_shows_the_window() {
    let cases: Vec<(&str, CorePhase, RemoteSeen, Duration)> = vec![
        (
            "core failed",
            CorePhase::Failed,
            RemoteSeen::NotYet,
            Duration::from_secs(1),
        ),
        (
            "key store refused",
            CorePhase::Ready,
            failed(Reason::KeyStoreRefused),
            Duration::from_secs(1),
        ),
        (
            "endpoint failed",
            CorePhase::Ready,
            failed(Reason::EndpointFailed),
            Duration::from_secs(1),
        ),
        (
            "off, also with the mark",
            CorePhase::Ready,
            view(RemoteState::Off),
            Duration::from_secs(1),
        ),
        (
            "the place closed",
            CorePhase::Ready,
            RemoteSeen::Closed,
            Duration::from_secs(1),
        ),
        (
            "no service in time",
            CorePhase::Ready,
            RemoteSeen::NotYet,
            close::START_LIMIT,
        ),
        (
            "the core starts too long",
            CorePhase::Starting,
            RemoteSeen::NotYet,
            close::START_LIMIT,
        ),
    ];
    for (name, core, remote, after) in cases {
        let rig = rig(RigOptions {
            hidden: true,
            ..RigOptions::default()
        });
        rig.set_remote(remote);
        rig.step_at(after, core, None);
        assert_eq!(rig.window.calls(), ["show"], "{name}");
        // The tray goes: remote access is not on.
        rig.step_at(after, core, None);
        assert_eq!(rig.window.calls(), ["show"], "{name}: one show");
    }
}

/// A start with no argument shows the window at once (`on_setup`); the loop
/// then does nothing more for the window.
#[test]
fn a_start_with_no_argument_leaves_the_window_as_it_is() {
    let rig = rig(RigOptions::default());
    rig.step_at(Duration::from_secs(1), CorePhase::Starting, None);
    rig.step_at(close::START_LIMIT * 2, CorePhase::Failed, None);
    assert!(rig.window.calls().is_empty());
    assert!(rig.tray_shows().is_empty());
}

/// A second start of the app shows the window of the first one
/// (`FocusServer`): the hidden start is then done.
#[test]
fn a_window_that_the_user_showed_ends_the_hidden_start() {
    let rig = rig(RigOptions {
        hidden: true,
        ..RigOptions::default()
    });
    *rig.window.shown.lock().unwrap() = true;
    rig.step_at(close::START_LIMIT, CorePhase::Failed, None);
    assert!(rig.window.calls().is_empty());
}

// ---------------------------------------------------------------------------
// The tray

#[test]
fn the_tray_shows_the_count_of_connected_phones_and_goes_with_remote_access() {
    let rig = rig(RigOptions {
        remote: view(RemoteState::On),
        ..RigOptions::default()
    });
    rig.step();
    rig.set_remote(RemoteSeen::View {
        state: RemoteState::On,
        start_at_login: false,
        stay_awake: StayAwake::Never,
        phones: 2,
    });
    rig.step();
    rig.step();
    assert_eq!(
        rig.tray_shows(),
        [
            TrayView {
                phones: 0,
                can_turn_off: true
            },
            TrayView {
                phones: 2,
                can_turn_off: true
            },
        ],
        "a call of the OS only on a change"
    );
    rig.set_remote(view(RemoteState::Off));
    rig.step();
    assert_eq!(rig.tray.removes.load(Ordering::SeqCst), 1);
}

/// "Turn off" of the tray runs in a task. A second click while it runs
/// does nothing, and the tray changes only with the state of the core.
#[tokio::test]
async fn turn_off_runs_in_a_task_and_the_tray_follows_the_core() {
    let rig = rig(RigOptions {
        remote: view(RemoteState::On),
        ..RigOptions::default()
    });
    rig.step();
    let held = rig.app.turn_off_gate.acquire_many(1000).await.unwrap();
    rig.background.turn_off();
    rig.background.turn_off();
    let app = Arc::clone(&rig.app);
    tokio::task::spawn_blocking(move || wait_until("turn off", || !app.calls().is_empty()))
        .await
        .unwrap();
    // The click returned at once; the menu is free. The tray shows the state
    // of the core, which is still on.
    rig.step();
    assert_eq!(rig.tray_shows().len(), 1);
    drop(held);
    let background = Arc::clone(&rig.background);
    tokio::task::spawn_blocking(move || {
        wait_until("end of the turn off", || {
            !background.turning_off.load(Ordering::SeqCst)
        });
    })
    .await
    .unwrap();
    assert_eq!(rig.app.calls(), ["turn_off"], "one turn off for two clicks");
    // The event of the core: off. Now the tray goes.
    rig.set_remote(view(RemoteState::Off));
    rig.step();
    assert_eq!(rig.tray.removes.load(Ordering::SeqCst), 1);
}

// ---------------------------------------------------------------------------
// Start at login

/// The login item follows the live state: on with "start at login", off
/// when remote access is off (also by the mark "off"), and no change while
/// it starts or failed.
#[test]
fn the_login_item_follows_the_live_state() {
    let rig = rig(RigOptions {
        remote: view_with(RemoteState::Starting, true, StayAwake::Never),
        ..RigOptions::default()
    });
    *rig.login.enabled.lock().unwrap() = true;
    rig.step();
    assert!(rig.login_calls().is_empty(), "starting: no change");
    rig.set_remote(view_with(
        RemoteState::Failed {
            reason: Reason::KeyStoreLocked,
        },
        false,
        StayAwake::Never,
    ));
    rig.step();
    assert!(rig.login_calls().is_empty(), "failed: no change");
    rig.set_remote(view_with(RemoteState::On, true, StayAwake::Never));
    rig.step();
    rig.step();
    assert_eq!(
        rig.login_calls(),
        ["is_enabled", "enable"],
        "one write that names this program, at the change only"
    );
    rig.set_remote(view_with(RemoteState::On, false, StayAwake::Never));
    rig.step();
    assert!(!*rig.login.enabled.lock().unwrap());
    rig.set_remote(view_with(RemoteState::On, true, StayAwake::Never));
    rig.step();
    assert!(*rig.login.enabled.lock().unwrap());
    // Off: the claim of the file does not keep the login item.
    rig.set_remote(view_with(RemoteState::Off, true, StayAwake::Never));
    rig.step();
    assert!(!*rig.login.enabled.lock().unwrap());
}

/// A start with the mark "off" removes a login item that stayed.
#[test]
fn a_start_with_the_mark_off_removes_the_login_item() {
    let rig = rig(RigOptions {
        hidden: true,
        ..RigOptions::default()
    });
    *rig.login.enabled.lock().unwrap() = true;
    *rig.app.off_marked.lock().unwrap() = Some(true);
    // The mark: the service starts off, whatever the file claims.
    rig.set_remote(view_with(RemoteState::Off, false, StayAwake::Never));
    rig.step();
    assert!(!*rig.login.enabled.lock().unwrap());
    assert_eq!(rig.window.calls(), ["show"]);
}

/// An `off` at the start with no mark can be a slow read of the settings
/// (`remote::SETTINGS_LIMIT`): the login item stays. A later `off` after
/// `on` is a choice of the user: the login item goes (review of PR #601,
/// P2-1).
#[test]
fn an_off_at_the_start_with_no_mark_keeps_the_login_item() {
    let rig = rig(RigOptions {
        hidden: true,
        ..RigOptions::default()
    });
    *rig.login.enabled.lock().unwrap() = true;
    rig.set_remote(view_with(RemoteState::Off, false, StayAwake::Never));
    rig.step();
    rig.step();
    assert!(rig.login_calls().is_empty(), "no read and no write");
    assert!(*rig.login.enabled.lock().unwrap());
    // The window shows: remote access is off.
    assert_eq!(rig.window.calls(), ["show"]);
    // The user turns it on, then off.
    rig.set_remote(view_with(RemoteState::Starting, false, StayAwake::Never));
    rig.step();
    rig.set_remote(view_with(RemoteState::Off, false, StayAwake::Never));
    rig.step();
    assert!(!*rig.login.enabled.lock().unwrap());
}

fn engine_facts(remote: RemoteSeen) -> Facts {
    Facts {
        now: Instant::now(),
        closes: 0,
        core: CorePhase::Ready,
        remote,
        off_marked: false,
        window_shown: true,
        agents_work: None,
        update_hold: false,
    }
}

/// While the updater holds new work, the login item does not change: the
/// stop of the update is not a choice of the user.
#[test]
fn the_login_item_does_not_change_during_an_update() {
    let mut engine = Engine::default();
    assert_eq!(
        engine.step(&engine_facts(view(RemoteState::On))).login_item,
        Some(false)
    );
    let facts = Facts {
        update_hold: true,
        ..engine_facts(view(RemoteState::Off))
    };
    assert_eq!(engine.step(&facts).login_item, None);
    let facts = Facts {
        update_hold: false,
        ..facts
    };
    assert_eq!(engine.step(&facts).login_item, Some(false));
}

// ---------------------------------------------------------------------------
// Stay awake

#[test]
fn the_sleep_lock_follows_remote_access_and_the_setting() {
    let rig = rig(RigOptions {
        remote: view_with(RemoteState::On, false, StayAwake::WhileRemoteAccessIsOn),
        ..RigOptions::default()
    });
    rig.step();
    assert_eq!(rig.awake.wait_for(1), ["take"]);
    rig.step();
    // A phone turned it off.
    rig.set_remote(view_with(
        RemoteState::Off,
        false,
        StayAwake::WhileRemoteAccessIsOn,
    ));
    rig.step();
    assert_eq!(rig.awake.wait_for(2), ["take", "release"]);
    // A failed start, and "Never": no lock.
    rig.set_remote(failed(Reason::EndpointFailed));
    rig.step();
    rig.set_remote(view_with(RemoteState::On, false, StayAwake::Never));
    rig.step();
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(rig.awake.names(), ["take", "release"]);
}

/// "While agents work": the lock holds while a member works, and 2 minutes
/// after the last turn.
#[test]
fn while_agents_work_the_lock_holds_two_minutes_after_the_last_turn() {
    let rig = rig(RigOptions {
        remote: view_with(RemoteState::On, false, StayAwake::WhileAgentsWork),
        ..RigOptions::default()
    });
    rig.step_at(Duration::from_secs(1), CorePhase::Ready, Some(false));
    rig.step_at(Duration::from_secs(10), CorePhase::Ready, Some(true));
    assert_eq!(rig.awake.wait_for(1), ["take"]);
    rig.step_at(Duration::from_secs(20), CorePhase::Ready, Some(false));
    rig.step_at(Duration::from_secs(129), CorePhase::Ready, None);
    std::thread::sleep(Duration::from_millis(30));
    assert_eq!(rig.awake.names(), ["take"]);
    rig.step_at(Duration::from_secs(130), CorePhase::Ready, None);
    assert_eq!(rig.awake.wait_for(2), ["take", "release"]);
}

/// The end of the app releases the lock, and the module acts no more.
#[test]
fn the_end_of_the_app_releases_the_lock() {
    let rig = rig(RigOptions {
        remote: view_with(RemoteState::On, true, StayAwake::WhileRemoteAccessIsOn),
        ..RigOptions::default()
    });
    rig.background.close_requested();
    rig.step();
    rig.awake.wait_for(1);
    rig.background.end();
    rig.set_remote(view(RemoteState::Off));
    rig.step();
    assert_eq!(rig.awake.wait_for(2)[..2], ["take", "release"]);
    assert_eq!(rig.window.calls(), ["hide"]);
    assert!(*rig.login.enabled.lock().unwrap());
}

// ---------------------------------------------------------------------------
// The agents that work

#[test]
fn a_room_works_by_the_rule_of_the_hold() {
    use MemberKind::{Agent, Human};
    use MemberState::{Compacting, Error, Held, Idle, NeedsApproval, Running, Starting, Stopped};
    for state in [Starting, Running, NeedsApproval, Compacting] {
        assert!(room_works(&[(Agent, false, state, false)]), "{state:?}");
        // A removed agent does not work.
        assert!(!room_works(&[(Agent, true, state, false)]), "{state:?}");
    }
    for state in [Idle, Held, Error, Stopped] {
        assert!(!room_works(&[(Agent, false, state, false)]), "{state:?}");
        // A delivery `in_turn` that the supervisor did not mark yet.
        assert!(room_works(&[(Agent, false, state, true)]), "{state:?}");
    }
    // The human never counts.
    assert!(!room_works(&[(Human, false, Running, true)]));
    assert!(!room_works(&[]));
}

// ---------------------------------------------------------------------------
// The order of the reads (review of PR #601, P1-1)

/// The probe of the review: the loop reads the facts, a close comes, and
/// the step runs with the old facts. The window must still come back when
/// remote access ends, and the tray must stay while the window is away.
#[test]
fn a_close_during_a_moment_of_the_loop_keeps_the_way_back() {
    for os in ["macos", "windows", "linux"] {
        let rig = rig(RigOptions {
            os,
            remote: view(RemoteState::On),
            ..RigOptions::default()
        });
        rig.step();
        let old = rig.facts_at(Duration::from_secs(2), CorePhase::Ready, None);
        assert!(old.window_shown);
        assert_eq!(rig.background.close_requested(), CloseAction::Hide);
        rig.background.step(&old);
        // The next moment reads again: the tray stays for the window.
        rig.step();
        assert!(rig.tray_shows().last().is_some(), "{os}");
        assert_eq!(rig.tray.removes.load(Ordering::SeqCst), 0, "{os}");
        rig.set_remote(view(RemoteState::Off));
        rig.step();
        let away = if os == "linux" { "minimize" } else { "hide" };
        assert_eq!(rig.window.calls(), [away, "show"], "{os}");
    }
}

/// A moment whose facts were read before a close changes nothing at all:
/// not the window, not the tray, not the login item, not the lock.
#[test]
fn old_facts_change_nothing() {
    let mut engine = Engine::default();
    let on = view_with(RemoteState::On, true, StayAwake::WhileRemoteAccessIsOn);
    let first = engine.step(&engine_facts(on.clone()));
    engine.went_away(Away::Hide);
    let old = Facts {
        remote: view(RemoteState::Off),
        ..engine_facts(on)
    };
    let wanted = engine.step(&old);
    assert_eq!(
        wanted,
        Wanted {
            window: None,
            ..first
        }
    );
    // A moment with the new count acts again.
    let fresh = Facts {
        closes: engine.closes(),
        window_shown: false,
        ..old
    };
    assert_eq!(engine.step(&fresh).window, Some(WindowAct::Show));
}

// ---------------------------------------------------------------------------
// The window at the start (review of PR #601, P2-4)

/// No argument: the window shows at once. `--hidden`: it stays away where
/// it hides, and shows minimized where it only minimizes. The loop then
/// shows it for each cause of a failed start
/// (`a_failed_hidden_start_shows_the_window`).
#[test]
fn the_window_at_the_start() {
    let window = FakeWindow::default();
    assert_eq!(start_window(&window, false, Away::Hide), None);
    assert_eq!(window.calls(), ["show"]);
    let window = FakeWindow::default();
    assert_eq!(start_window(&window, false, Away::Minimize), None);
    assert_eq!(window.calls(), ["show"]);
    let window = FakeWindow::default();
    assert_eq!(start_window(&window, true, Away::Hide), Some(Away::Hide));
    assert!(window.calls().is_empty());
    let window = FakeWindow::default();
    assert_eq!(
        start_window(&window, true, Away::Minimize),
        Some(Away::Minimize)
    );
    assert_eq!(window.calls(), ["show", "minimize"]);
}

/// The main window starts hidden only together with the one call that
/// shows it: `on_setup` calls `start_window` with the argument of the
/// process, and `start_window` shows the window with no `--hidden`.
#[test]
fn the_config_hides_the_window_only_with_the_call_that_shows_it() {
    let config: serde_json::Value =
        serde_json::from_str(include_str!("../../tauri.conf.json")).unwrap();
    let windows = config["app"]["windows"].as_array().unwrap();
    let main = windows
        .iter()
        .find(|window| window["label"] == crate::MAIN_WINDOW)
        .unwrap();
    assert_eq!(main["visible"], serde_json::Value::Bool(false));

    let source = include_str!("mod.rs");
    let body = |name: &str| {
        let start = source.find(&format!("pub fn {name}")).unwrap();
        let end = source[start..].find("\n}\n").unwrap();
        source[start..start + end].to_owned()
    };
    let setup = body("on_setup");
    assert!(
        setup.contains("start_window(")
            && setup.contains("close::hidden_start(std::env::args_os())"),
        "on_setup must decide the window by start_window: {setup}"
    );
    let start = body("start_window");
    assert!(
        start.contains("if !hidden {\n        window.show();"),
        "start_window must show the window with no --hidden: {start}"
    );
    // `lib.rs` calls the setup of the module.
    assert!(include_str!("../lib.rs").contains("background::on_setup("));
}

/// The first start after an install shows the window: `state::start` calls
/// `focus_main_window` (`UpdateAtStart::focus_window`). A start at login
/// that the updater restarted keeps `--hidden`, so the module must keep a
/// window that another part showed, also while remote access is on
/// (review of PR #601, P2-5).
#[test]
fn a_window_that_the_updater_shows_after_an_install_stays() {
    let rig = rig(RigOptions {
        hidden: true,
        remote: view(RemoteState::On),
        ..RigOptions::default()
    });
    rig.step();
    assert!(rig.window.calls().is_empty(), "remote access is on");
    // `focus_main_window` after the ready core.
    *rig.window.shown.lock().unwrap() = true;
    rig.step();
    rig.set_remote(view(RemoteState::Off));
    rig.step();
    assert!(rig.window.calls().is_empty(), "no hide, and no second show");
    // A close now is a close of the user again.
    rig.set_remote(view(RemoteState::On));
    assert_eq!(rig.background.close_requested(), CloseAction::Hide);
}

// ---------------------------------------------------------------------------
// A fault of the loop (review of PR #601, P3-5)

/// A panic of a call of the OS ends the loop. The module logs it, releases
/// the sleep lock, shows the window, and a later close only minimizes.
#[tokio::test]
async fn a_fault_of_the_loop_releases_the_lock_and_shows_the_window() {
    let rig = rig(RigOptions {
        remote: view_with(RemoteState::On, false, StayAwake::WhileRemoteAccessIsOn),
        tray_panics_at: Some(2),
        ..RigOptions::default()
    });
    let task = tokio::spawn(Arc::clone(&rig.background).run());
    let awake = rig.awake.clone();
    tokio::task::spawn_blocking(move || awake.wait_for(1))
        .await
        .unwrap();
    assert_eq!(rig.background.close_requested(), CloseAction::Hide);
    // A new count of phones: the second show of the tray panics.
    rig.set_remote(RemoteSeen::View {
        state: RemoteState::On,
        start_at_login: false,
        stay_awake: StayAwake::WhileRemoteAccessIsOn,
        phones: 1,
    });
    rig.background.wake();
    tokio::time::timeout(Duration::from_secs(10), task)
        .await
        .expect("the loop ends")
        .unwrap();
    let awake = rig.awake.clone();
    let names = tokio::task::spawn_blocking(move || awake.wait_for(2))
        .await
        .unwrap();
    assert_eq!(names[..2], ["take", "release"]);
    assert_eq!(rig.window.calls(), ["hide", "show"]);
    assert_eq!(rig.background.close_requested(), CloseAction::Hide);
    assert_eq!(rig.window.calls(), ["hide", "show", "minimize"]);
}

// ---------------------------------------------------------------------------
// The rule of the agents that work (review of PR #601, P3-2)

/// `room_works` and the hold of the updater (`hub/hold.rs`,
/// `working_members`, which the hub keeps private) use one rule. The test
/// reads both sources and fails when they differ.
#[test]
fn the_rule_of_the_agents_is_the_rule_of_the_hold() {
    fn states(source: &str, from: &str) -> Vec<String> {
        let start = source.find(from).unwrap();
        let block = &source[start..];
        let end = block.find("\n}\n").unwrap_or(block.len());
        let mut found: Vec<String> = block[..end]
            .split("MemberState::")
            .skip(1)
            .map(|rest| {
                rest.chars()
                    .take_while(char::is_ascii_alphanumeric)
                    .collect::<String>()
            })
            .collect();
        found.sort();
        found.dedup();
        found
    }
    let hold = include_str!("../hub/hold.rs");
    let ours = include_str!("mod.rs");
    let hold_fn = &hold[hold.find("async fn working_members").unwrap()..];
    let hold_fn = &hold_fn[..hold_fn.find("\n    }\n").unwrap()];
    let mut hold_states: Vec<String> = hold_fn
        .split("MemberState::")
        .skip(1)
        .map(|rest| {
            rest.chars()
                .take_while(char::is_ascii_alphanumeric)
                .collect::<String>()
        })
        // The hold shows a member of an `in_turn` row as `running`.
        .collect();
    hold_states.sort();
    hold_states.dedup();
    assert_eq!(states(ours, "pub fn room_works"), hold_states);
    for part in [
        "RoomState::Closed",
        "member.kind == MemberKind::Agent && member.removed_at.is_none()",
        "slots.contains(&member.id)",
    ] {
        assert!(hold_fn.contains(part), "the hold no longer has {part}");
    }
    let ours_fn = &ours[ours.find("pub async fn rooms_with_work").unwrap()..];
    for part in [
        "RoomState::Closed",
        "member.removed_at.is_some()",
        "slots.contains(&member.id)",
    ] {
        assert!(
            ours_fn.contains(part),
            "rooms_with_work no longer has {part}"
        );
    }
}

/// The close counts itself only after the call of the OS: inside `hide` and
/// `minimize` the engine still has the count from before the close. With
/// the count first, a moment of the loop could read the new count and the
/// window from before the hide, and forget that the window is away
/// (review of PR #601, verify 2, P2-1).
#[test]
fn a_close_counts_itself_after_the_window_went_away() {
    for os in ["macos", "linux"] {
        let rig = rig(RigOptions {
            os,
            remote: view(RemoteState::On),
            ..RigOptions::default()
        });
        let seen = Arc::new(Mutex::new(Vec::new()));
        let background = Arc::downgrade(&rig.background);
        let record = Arc::clone(&seen);
        *rig.window.on_away.lock().unwrap() = Some(Box::new(move || {
            let background = background.upgrade().unwrap();
            record.lock().unwrap().push(background.engine().closes());
        }));
        let before = rig.background.engine().closes();
        assert_eq!(rig.background.close_requested(), CloseAction::Hide);
        assert_eq!(*seen.lock().unwrap(), [before], "{os}");
        assert_eq!(rig.background.engine().closes(), before + 1, "{os}");
    }
}

/// Wakes the loop until it ran `count` more moments: each moment reads the
/// remote state one time first, so the second read after a change proves
/// that one whole moment saw the change. No fixed time: a slow runner only
/// takes longer.
async fn moments(rig: &Arc<Rig>, count: usize) {
    let rig = Arc::clone(rig);
    tokio::task::spawn_blocking(move || {
        let target = rig.app.remote_reads() + count;
        let deadline = Instant::now() + Duration::from_secs(20);
        while rig.app.remote_reads() < target {
            assert!(Instant::now() < deadline, "the loop did not run");
            rig.background.wake();
            std::thread::sleep(Duration::from_millis(5));
        }
    })
    .await
    .unwrap();
}

/// A read of the mark "off" that fails changes nothing for the login item
/// (verify 2, P3-1). Only a mark that exists removes it at the start.
#[tokio::test]
async fn a_failed_read_of_the_mark_keeps_the_login_item() {
    let rig = Arc::new(rig(RigOptions {
        remote: view(RemoteState::Off),
        ..RigOptions::default()
    }));
    *rig.login.enabled.lock().unwrap() = true;
    *rig.app.off_marked.lock().unwrap() = None;
    let task = tokio::spawn(Arc::clone(&rig.background).run());
    moments(&rig, 3).await;
    assert!(rig.app.mark_reads() >= 1);
    assert!(*rig.login.enabled.lock().unwrap());
    assert!(rig.login_calls().is_empty());
    rig.background.end();
    task.await.unwrap();
}

/// The loop reads the mark one time for each period of `off`, not at each
/// moment (verify 2, P3-1). It waits for counts of moments, not for a time
/// (verify 3, P3-B).
#[tokio::test]
async fn the_loop_reads_the_mark_once_for_each_period_of_off() {
    let rig = Arc::new(rig(RigOptions {
        remote: view(RemoteState::Off),
        ..RigOptions::default()
    }));
    let task = tokio::spawn(Arc::clone(&rig.background).run());
    moments(&rig, 5).await;
    assert_eq!(rig.app.mark_reads(), 1, "one read while off");
    // On, then off again: a new period, one more read.
    rig.set_remote(view(RemoteState::On));
    moments(&rig, 2).await;
    rig.set_remote(view(RemoteState::Off));
    moments(&rig, 5).await;
    assert_eq!(rig.app.mark_reads(), 2);
    rig.background.end();
    task.await.unwrap();
}

/// The probe of verify 3 (P3-A): `failed`, then a "Turn off", whose state
/// `off` comes before its mark. The loop reads "no mark" at the first
/// moment of `off`, but the `failed` of this run already makes the `off` a
/// choice of the user: the login item goes, with no wait for the mark.
#[tokio::test]
async fn a_turn_off_after_a_failed_start_removes_the_login_item() {
    let rig = Arc::new(rig(RigOptions {
        remote: view_with(
            RemoteState::Failed {
                reason: Reason::KeyStoreLocked,
            },
            true,
            StayAwake::Never,
        ),
        ..RigOptions::default()
    }));
    *rig.login.enabled.lock().unwrap() = true;
    let task = tokio::spawn(Arc::clone(&rig.background).run());
    moments(&rig, 2).await;
    assert!(rig.login_calls().is_empty(), "failed: no change");
    // "Turn off": the state first, the mark a moment later.
    rig.set_remote(view_with(RemoteState::Off, false, StayAwake::Never));
    moments(&rig, 2).await;
    assert_eq!(rig.app.mark_reads(), 1);
    assert!(!*rig.login.enabled.lock().unwrap());
    *rig.app.off_marked.lock().unwrap() = Some(true);
    moments(&rig, 3).await;
    assert_eq!(rig.login_calls(), ["is_enabled", "disable"], "one removal");
    rig.background.end();
    task.await.unwrap();
}

/// The tray's "Turn off" waits for its answer at most
/// `TURN_OFF_ANSWER_LIMIT` (design 9.4: its answer can wait for the lock).
/// Then the tray takes a new click, and the first change runs on.
#[tokio::test(start_paused = true)]
async fn the_turn_off_of_the_tray_waits_for_its_answer_at_most_the_limit() {
    let rig = rig(RigOptions {
        remote: view(RemoteState::On),
        ..RigOptions::default()
    });
    let held = rig.app.turn_off_gate.acquire_many(1000).await.unwrap();
    rig.background.turn_off();
    tokio::time::sleep(TURN_OFF_ANSWER_LIMIT / 2).await;
    assert!(rig.background.turning_off.load(Ordering::SeqCst));
    tokio::time::sleep(TURN_OFF_ANSWER_LIMIT).await;
    assert!(!rig.background.turning_off.load(Ordering::SeqCst));
    // A new click runs a second change while the first one still waits.
    rig.background.turn_off();
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert_eq!(rig.app.calls(), ["turn_off", "turn_off"]);
    drop(held);
}
