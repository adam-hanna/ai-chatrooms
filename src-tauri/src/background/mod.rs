//! The life of the desktop app while remote access is on: the tray, the
//! close of the window, the start at login and the stay awake
//! (`docs/design-phone.md`, section 13; phone issue 2.3).
//!
//! - [`close`]: the table of section 13.1, the argument `--hidden` and the
//!   start with no window.
//! - [`tray`]: the tray icon and its menu, and the question before a quit.
//! - [`autostart`]: the login item of the OS.
//! - [`awake`]: "Keep the computer awake".
//!
//! Each file has a pure rule and a thin call to the OS behind a trait.
//! [`Engine`] puts the rules together: from the facts of one moment
//! ([`Facts`]) it gives what the app wants ([`Wanted`]). [`Background`] does
//! it through the traits of the OS ([`Os`]) and runs one loop: it wakes at
//! each `remote://changed` and each [`TICK`], so a state that changed with
//! no event (a stop of the updater, an event lost in a full lane of the
//! window) is seen too. The tests give fakes of each trait: no test makes a
//! tray icon, a login entry, a sleep lock or a panel of the machine.
//!
//! **Live state, not claims.** The fields of `remote::RemoteSettings` are
//! claims of the file that are not checked. This module never reads them:
//! it follows the state of the service (`RemoteAccess::view`), which comes
//! only after the check, and which is `off` with the mark "off".
//!
//! **A quit stops remote access, it does not turn it off.** "Quit" calls
//! `RemoteAccess::stop` (no lock, at most `remote::STOP_LIMIT`), then the
//! exit of the app, whose `Core::shutdown` calls the same stop again; the
//! second call does nothing. No mark is written, the login item does not
//! change, and remote access comes back at the next start as the user left
//! it.
//!
//! **Core code only.** The tray, its menu, the panels and the login item are
//! calls of the core. The main window gets no new permission
//! (`tests/tauri_hardening.rs`). Platform code stays in `process/platform*`:
//! this module gets the click on the icon in the Dock
//! (`platform::dock_reopen`) and the check of the library of the tray
//! (`platform::tray_library_loads`) from there, and reads only
//! `std::env::consts::OS`. It starts no program.
//!
//! No provider name in this module (`tests/architecture.rs`).

pub mod autostart;
pub mod awake;
pub mod close;
pub mod tray;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use aichatrooms_remote::view::{RemoteAccessChange, RemoteAccessView, RemoteState, StayAwake};
use async_trait::async_trait;
use tauri::{App, AppHandle, Listener as _, Manager as _, RunEvent, Runtime, Window};
use tauri_plugin_dialog::{DialogExt as _, MessageDialogButtons, MessageDialogKind};

use self::autostart::{LoginItem, LoginWorker, PluginLoginItem};
use self::awake::{Awake, KeepAwakeOs};
use self::close::{Away, CloseStep, StartSeen, StartStep};
use self::tray::{TauriTray, TrayOs, TrayView};
use crate::model::{MemberKind, MemberState, RoomState};
use crate::process::platform;
use crate::remote::RemoteAccess;
use crate::state::{CoreState, UpdateHold};
use crate::store::Store;
use crate::update::UpdateService;

/// The pause of the loop when no event comes.
pub const TICK: Duration = Duration::from_secs(2);

/// How often the loop reads which agents work, while "Keep the computer
/// awake" is "While agents work" and remote access is on. The 2 minutes of
/// section 13.3 make a short delay harmless.
pub const AGENTS_POLL: Duration = Duration::from_secs(15);

/// The most time of the read of the agents that work.
pub const AGENTS_READ_LIMIT: Duration = Duration::from_secs(2);

/// The longest wait of the tray's "Turn off" for its answer
/// (`docs/design-phone.md`, section 9.4: the effects of "Turn off" come at
/// once, and its answer can wait for the lock of the changes). After it the
/// tray takes a new click; the change runs on in its own task and is not
/// cancelled.
pub const TURN_OFF_ANSWER_LIMIT: Duration = Duration::from_secs(10);

/// What a close of the main window does (`docs/design-phone.md`, section
/// 13.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseAction {
    /// The window closes, and the app ends, as today.
    Close,
    /// The window goes away: it hides, or it minimizes where the tray is
    /// not a sure way back ([`close::away_mode`]). [`on_close`] did it
    /// already. The core, the agents and the phones go on.
    Hide,
}

// ---------------------------------------------------------------------------
// The rules together

/// The phase of the start of the core.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CorePhase {
    Starting,
    Ready,
    Failed,
}

/// What the app knows about remote access.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteSeen {
    /// No service yet: the core starts, or the service comes next.
    NotYet,
    /// No service any more: the core stops, or did not start.
    Closed,
    /// The state of the service.
    View {
        state: RemoteState,
        start_at_login: bool,
        stay_awake: StayAwake,
        phones: usize,
    },
}

impl RemoteSeen {
    /// The facts of a view of the service.
    pub fn of(view: &RemoteAccessView) -> Self {
        Self::View {
            state: view.state.clone(),
            start_at_login: view.start_at_login,
            stay_awake: view.stay_awake,
            phones: view.phones.iter().filter(|phone| phone.connected).count(),
        }
    }

    /// On, or starts: the rows "On" of section 13.1.
    pub fn on(&self) -> bool {
        matches!(
            self,
            Self::View {
                state: RemoteState::On | RemoteState::Starting,
                ..
            }
        )
    }

    /// "While agents work" needs a read of the agents.
    fn reads_agents(&self) -> bool {
        matches!(
            self,
            Self::View {
                state: RemoteState::On,
                stay_awake: StayAwake::WhileAgentsWork,
                ..
            }
        )
    }
}

/// The facts of one moment.
///
/// **The order of the reads.** The loop reads [`Engine::closes`] first, then
/// the remote state, then the window. A close request runs on the main
/// thread and can come between two reads. It counts itself only after it
/// put the window away ([`Engine::went_away`]). So a moment whose `closes`
/// differs from the count of the engine holds facts from before a close,
/// and the engine does not act on them (review of PR #601, P1-1).
#[derive(Debug, Clone)]
pub struct Facts {
    pub now: Instant,
    /// The count of closes ([`Engine::closes`]) before the other reads.
    pub closes: u64,
    pub core: CorePhase,
    pub remote: RemoteSeen,
    /// The mark "off" of remote access exists. The loop reads it one time
    /// for each period of the state `off` ([`Background::run`]); a read that
    /// fails is `false`, so it changes nothing for the login item.
    pub off_marked: bool,
    /// The main window shows and is not minimized. A failed read is `false`.
    pub window_shown: bool,
    /// A member is in a turn now. `None`: not read this time.
    pub agents_work: Option<bool>,
    /// The updater holds new work: it stops the app soon.
    pub update_hold: bool,
}

/// What the window must do now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowAct {
    Show,
    Minimize,
}

/// What the app wants at one moment.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Wanted {
    /// A one-time act of the window.
    pub window: Option<WindowAct>,
    pub tray: Option<TrayView>,
    /// `None`: no change of the login item.
    pub login_item: Option<bool>,
    pub awake: bool,
}

/// The state of the rules between two moments. Pure: no OS, no clock.
#[derive(Debug, Default)]
pub struct Engine {
    /// The count of the closes that put the window away ([`Facts`]).
    closes: u64,
    /// The last wish with no act of the window: the answer to a moment with
    /// old facts.
    last: Wanted,
    /// Remote access was `on`, `starting` or `failed` in this run. Only then
    /// is a later `off` a choice of the user for the login item: an `off` at
    /// the start can be a slow read of the settings (review of PR #601,
    /// P2-1). The service is `failed` only after a start that the file asked
    /// for, and it leaves `failed` for `off` only by a "Turn off" or a
    /// "Reset"; "Turn off" sets `off` before it writes the mark, so the
    /// mark alone would come too late (verify 3, P3-A).
    seen_on: bool,
    /// The time of a start with `--hidden` that is not decided yet.
    start: Option<Instant>,
    /// The window is away by the app, and how.
    away: Option<Away>,
    /// The tray could not be made. It stays so for this run.
    tray_failed: bool,
    /// The last time that a member was seen in a turn.
    last_work: Option<Instant>,
    /// The app ends: no more act.
    ending: bool,
}

impl Engine {
    /// The rules at the start: `hidden` is a start with `--hidden` at `now`,
    /// whose window went away by `away`.
    pub fn new(hidden: Option<(Instant, Away)>) -> Self {
        Self {
            start: hidden.map(|(at, _)| at),
            away: hidden.map(|(_, away)| away),
            ..Self::default()
        }
    }

    /// The rules for the facts of one moment.
    pub fn step(&mut self, facts: &Facts) -> Wanted {
        if self.ending {
            return Wanted::default();
        }
        if facts.closes != self.closes {
            // A close came after the reads: the facts are old. The close
            // woke the loop, so the next moment reads again.
            return self.last.clone();
        }
        if facts.remote.on()
            || matches!(
                facts.remote,
                RemoteSeen::View {
                    state: RemoteState::Failed { .. },
                    ..
                }
            )
        {
            self.seen_on = true;
        }
        if facts.window_shown {
            // The user brought the window back (the Dock, a second start).
            self.away = None;
            self.start = None;
        }
        let remote_on = facts.remote.on();
        let mut window = None;
        if let Some(start) = self.start {
            let seen = match (&facts.core, &facts.remote) {
                (CorePhase::Failed, _) => StartSeen::CoreFailed,
                (_, RemoteSeen::View { .. }) => StartSeen::Remote { on: remote_on },
                (_, RemoteSeen::Closed) => StartSeen::Remote { on: false },
                (CorePhase::Starting, RemoteSeen::NotYet) => StartSeen::CoreStarting,
                (CorePhase::Ready, RemoteSeen::NotYet) => StartSeen::NoService,
            };
            match close::hidden_start_step(seen, facts.now.saturating_duration_since(start)) {
                StartStep::Wait => {}
                StartStep::Keep => self.start = None,
                StartStep::Show => {
                    self.start = None;
                    self.away = None;
                    window = Some(WindowAct::Show);
                }
            }
        } else if close::shows_again(self.away.is_some(), remote_on) {
            self.away = None;
            window = Some(WindowAct::Show);
        }
        if self.tray_failed && self.away == Some(Away::Hide) {
            // No tray: a hidden window has no way back. Minimize it.
            self.away = Some(Away::Minimize);
            window = Some(WindowAct::Minimize);
        }
        let tray = if self.tray_failed {
            None
        } else {
            let phones = match &facts.remote {
                RemoteSeen::View { phones, .. } => *phones,
                _ => 0,
            };
            tray::tray_view(remote_on, self.away.is_some(), phones)
        };
        let login_item = match &facts.remote {
            RemoteSeen::View {
                state,
                start_at_login,
                ..
            } if !facts.update_hold => autostart::login_item_wanted(
                state,
                *start_at_login,
                self.seen_on || facts.off_marked,
            ),
            _ => None,
        };
        if facts.agents_work == Some(true) {
            self.last_work = Some(facts.now);
        }
        let awake = match &facts.remote {
            RemoteSeen::View {
                state: RemoteState::On,
                stay_awake,
                ..
            } => awake::wants_awake(*stay_awake, true, self.last_work, facts.now),
            _ => false,
        };
        self.last = Wanted {
            window: None,
            tray: tray.clone(),
            login_item,
            awake,
        };
        Wanted {
            window,
            tray,
            login_item,
            awake,
        }
    }

    /// The count of the closes that put the window away. The loop reads it
    /// before the other facts ([`Facts`]).
    pub fn closes(&self) -> u64 {
        self.closes
    }

    /// What a close request of the main window does, on `os`. It changes
    /// nothing: the caller puts the window away, then calls
    /// [`Engine::went_away`].
    pub fn close(&self, remote_on: bool, os: &str) -> CloseStep {
        if self.ending {
            return CloseStep::Close;
        }
        close::close_action(remote_on, close::away_mode(os, self.tray_failed))
    }

    /// The window went away by `away`: a close request, after the call of
    /// the OS.
    pub fn went_away(&mut self, away: Away) {
        self.away = Some(away);
        self.closes += 1;
    }

    /// The app showed the window.
    pub fn shown(&mut self) {
        self.away = None;
        self.start = None;
    }

    /// The tray could not be made, or the loop ended with a fault: a close
    /// then only minimizes, so the window always has a way back.
    pub fn set_tray_failed(&mut self) {
        self.tray_failed = true;
    }

    /// The app ends.
    pub fn end(&mut self) {
        self.ending = true;
    }

    pub fn ending(&self) -> bool {
        self.ending
    }
}

// ---------------------------------------------------------------------------
// The OS

/// The main window.
pub trait WindowOs: Send + Sync {
    /// The window shows and is not minimized.
    fn shown(&self) -> bool;
    /// Shows the window in front (also from minimized).
    fn show(&self);
    fn hide(&self);
    fn minimize(&self);
}

/// The panels of the OS.
pub trait Panels: Send + Sync {
    /// The question before a quit. `true` for "Quit". It blocks.
    fn ask_quit(&self, text: &str) -> bool;
    /// A panel with one button. It blocks.
    fn tell(&self, text: &str);
}

/// The parts of the app that the module reads and calls.
#[async_trait]
pub trait AppParts: Send + Sync {
    fn product(&self) -> String;
    fn remote(&self) -> RemoteSeen;
    fn update_hold(&self) -> bool;
    /// The mark "off" of remote access exists. `None` when the app cannot
    /// tell (no data directory yet, or a failed read). It blocks: a read of
    /// the file system.
    fn off_marked(&self) -> Option<bool>;
    /// The updater holds back an exit (it installs).
    fn holds_exit(&self) -> bool;
    /// The count of rooms where a member is in a turn.
    async fn rooms_with_work(&self) -> Result<usize, String>;
    /// `RemoteAccess::stop`.
    async fn stop_remote(&self);
    /// "Turn off" of remote access, as from the page.
    async fn turn_off(&self);
    /// Ends the live pairing of remote access, as "Cancel" of the page
    /// does. It never waits.
    fn cancel_pairing(&self);
    /// Ends the app through its exit events.
    fn exit(&self);
    /// The data directory, when the core is ready.
    fn data_dir(&self) -> Option<PathBuf>;
}

/// Each call of the OS of the module.
pub struct Os {
    pub os: &'static str,
    pub window: Arc<dyn WindowOs>,
    pub tray: Arc<dyn TrayOs>,
    pub login: Arc<dyn LoginItem>,
    pub awake: Awake,
    pub panels: Arc<dyn Panels>,
    pub app: Arc<dyn AppParts>,
}

/// What the module did last, so that it calls the OS only on a change.
#[derive(Debug, Default)]
struct Applied {
    tray: Option<TrayView>,
    login_item: Option<bool>,
    awake: bool,
}

/// The tray, the close, the start at login and the stay awake of one run of
/// the app. The app keeps it as Tauri state.
pub struct Background {
    engine: Mutex<Engine>,
    login: LoginWorker,
    applied: Mutex<Applied>,
    core: Mutex<CorePhase>,
    notify: tokio::sync::Notify,
    quitting: AtomicBool,
    turning_off: AtomicBool,
    os: Os,
}

impl Background {
    /// `hidden`: a start with `--hidden` at this time, with this way away.
    pub fn new(os: Os, hidden: Option<(Instant, Away)>) -> Self {
        Self {
            engine: Mutex::new(Engine::new(hidden)),
            login: LoginWorker::new(Arc::clone(&os.login)),
            applied: Mutex::new(Applied::default()),
            core: Mutex::new(CorePhase::Starting),
            notify: tokio::sync::Notify::new(),
            quitting: AtomicBool::new(false),
            turning_off: AtomicBool::new(false),
            os,
        }
    }

    fn engine(&self) -> MutexGuard<'_, Engine> {
        self.engine.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Wakes the loop.
    pub fn wake(&self) {
        self.notify.notify_one();
    }

    /// The end of the start of the core.
    pub fn set_core(&self, phase: CorePhase) {
        *self.core.lock().unwrap_or_else(PoisonError::into_inner) = phase;
        self.wake();
    }

    fn core(&self) -> CorePhase {
        *self.core.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// One moment: the rules, then the calls of the OS. It blocks on the
    /// main thread of the app: call it from a blocking task.
    pub fn step(&self, facts: &Facts) {
        let wanted = self.engine().step(facts);
        self.apply(&wanted);
    }

    fn apply(&self, wanted: &Wanted) {
        match wanted.window {
            Some(WindowAct::Show) => self.os.window.show(),
            Some(WindowAct::Minimize) => {
                self.os.window.show();
                self.os.window.minimize();
            }
            None => {}
        }
        let mut applied = self.applied.lock().unwrap_or_else(PoisonError::into_inner);
        if wanted.tray != applied.tray {
            match &wanted.tray {
                Some(view) => match self.os.tray.show(view) {
                    Ok(()) => applied.tray = Some(view.clone()),
                    Err(error) => {
                        tracing::warn!(%error, "the tray icon cannot be made; a close minimizes the window");
                        applied.tray = None;
                        drop(applied);
                        self.engine().set_tray_failed();
                        self.wake();
                        return;
                    }
                },
                None => {
                    self.os.tray.remove();
                    applied.tray = None;
                }
            }
        }
        if wanted.login_item.is_some() && wanted.login_item != applied.login_item {
            applied.login_item = wanted.login_item;
            if let Some(on) = wanted.login_item {
                // At most `autostart::WRITE_LIMIT`; a later answer is logged.
                self.login.apply(on);
            }
        }
        if wanted.awake != applied.awake {
            applied.awake = wanted.awake;
            self.os.awake.set(wanted.awake);
        }
    }

    /// The loop of the module, until the app ends.
    ///
    /// A step ends the loop in two ways only: the app ends (the engine is
    /// `ending`), or the blocking task of the step does not complete: a
    /// panic of a call of the OS (the tray, the window, the login item), or
    /// the stop of the runtime at the exit. Then [`Background::loop_failed`]
    /// logs it, releases the sleep lock and shows the window.
    ///
    /// The mark "off" matters only for an `off` at the start of a run (the
    /// login item, [`Engine`]). So the loop reads it one time for each
    /// period of the state `off`, in the blocking task, and not at each
    /// moment: `off` is the usual state of a user with no remote access.
    pub async fn run(self: Arc<Self>) {
        let mut last_read: Option<Instant> = None;
        let mut mark: Option<bool> = None;
        loop {
            let now = Instant::now();
            let closes = self.engine().closes();
            let remote = self.os.app.remote();
            let is_off = matches!(
                remote,
                RemoteSeen::View {
                    state: RemoteState::Off,
                    ..
                }
            );
            if !is_off {
                mark = None;
            }
            let known_mark = mark;
            let agents_work = if remote.reads_agents()
                && last_read.is_none_or(|at| now - at >= AGENTS_POLL)
            {
                last_read = Some(now);
                match tokio::time::timeout(AGENTS_READ_LIMIT, self.os.app.rooms_with_work()).await {
                    Ok(Ok(rooms)) => Some(rooms > 0),
                    Ok(Err(error)) => {
                        tracing::debug!(%error, "the agents that work were not read");
                        None
                    }
                    Err(_) => None,
                }
            } else {
                None
            };
            let this = Arc::clone(&self);
            let core = self.core();
            let update_hold = self.os.app.update_hold();
            let stepped = tokio::task::spawn_blocking(move || {
                let off_marked = match known_mark {
                    Some(marked) => marked,
                    None if is_off => this.os.app.off_marked().unwrap_or_else(|| {
                        tracing::debug!(
                            "the mark \"off\" cannot be read: no change of the login item"
                        );
                        false
                    }),
                    None => false,
                };
                let facts = Facts {
                    now,
                    closes,
                    core,
                    remote,
                    off_marked,
                    window_shown: this.os.window.shown(),
                    agents_work,
                    update_hold,
                };
                this.step(&facts);
                off_marked
            })
            .await;
            if self.engine().ending() {
                return;
            }
            match stepped {
                Ok(off_marked) if is_off => mark = Some(off_marked),
                Ok(_) => {}
                Err(error) => {
                    self.loop_failed(&error.to_string());
                    return;
                }
            }
            tokio::select! {
                () = self.notify.notified() => {}
                () = tokio::time::sleep(TICK) => {}
            }
        }
    }

    /// The step of the loop did not complete. The module then acts no more
    /// by itself: the error goes to the log, the sleep lock goes, the window
    /// shows, and a later close only minimizes. "Open" and "Quit" of the
    /// tray still work.
    fn loop_failed(&self, error: &str) {
        tracing::error!(%error, "the loop of the tray and of the window ended with a fault");
        self.os.awake.end();
        self.engine().set_tray_failed();
        self.os.window.show();
    }

    /// A close request of the main window. It puts the window away itself.
    pub fn close_requested(self: &Arc<Self>) -> CloseAction {
        let remote_on = self.os.app.remote().on();
        let step = self.engine().close(remote_on, self.os.os);
        let CloseStep::Away(away) = step else {
            return CloseAction::Close;
        };
        match away {
            Away::Hide => self.os.window.hide(),
            Away::Minimize => self.os.window.minimize(),
        }
        // Issue #599: the settings page stays mounted while the window is
        // away, so its pairing code would stay live with nobody to see it.
        // The core ends the pairing window.
        self.os.app.cancel_pairing();
        // Counted after the call of the OS: a moment of the loop that read
        // the window before it is then old ([`Facts`]).
        self.engine().went_away(away);
        self.wake();
        let this = Arc::clone(self);
        drop(tauri::async_runtime::spawn_blocking(move || {
            this.first_close_panel();
        }));
        CloseAction::Hide
    }

    /// The panel of the first close (section 13.1). The file of the data
    /// directory says that it was shown. With no data directory, no panel.
    fn first_close_panel(&self) {
        let Some(dir) = self.os.app.data_dir() else {
            return;
        };
        let file = dir.join(close::CLOSE_TOLD_FILE);
        if file.try_exists().unwrap_or(true) {
            return;
        }
        if let Err(error) = platform::write_private_file(&file, b"") {
            // No panel when the app cannot remember it: else it would show
            // at each close.
            tracing::warn!(%error, "the panel of the first close is not shown");
            return;
        }
        let text = close::first_close_text(&self.os.app.product(), self.os.os);
        self.os.panels.tell(&text);
    }

    /// Shows the window: "Open" of the tray, the icon in the Dock.
    pub fn show_window(&self) {
        self.engine().shown();
        self.os.window.show();
        self.wake();
    }

    /// "Turn off remote access" of the tray. It runs in a task, so the menu
    /// stays free; the tray shows the state from the event of the core,
    /// never from the click. A second click while one runs does nothing.
    pub fn turn_off(self: &Arc<Self>) {
        if self.turning_off.swap(true, Ordering::SeqCst) {
            return;
        }
        let this = Arc::clone(self);
        spawn(async move {
            // The change runs in a task of its own: a late answer does not
            // cancel it (a drop of its future could stop the write of the
            // signed file).
            let app = Arc::clone(&this.os.app);
            let change = tokio::spawn(async move { app.turn_off().await });
            if tokio::time::timeout(TURN_OFF_ANSWER_LIMIT, change)
                .await
                .is_err()
            {
                tracing::warn!("the turn off of the tray did not answer in time; it goes on");
            }
            this.turning_off.store(false, Ordering::SeqCst);
            this.wake();
        });
    }

    /// "Quit" of the tray (section 13.1). While agents work it asks first.
    /// A second click while one runs does nothing.
    pub fn quit(self: &Arc<Self>) {
        if self.quitting.swap(true, Ordering::SeqCst) {
            return;
        }
        let this = Arc::clone(self);
        drop(tauri::async_runtime::spawn(async move {
            this.quit_now().await;
        }));
    }

    /// The steps of [`Background::quit`]. A read of the agents that fails or
    /// takes longer than [`AGENTS_READ_LIMIT`] asks: it never counts as "no
    /// work".
    pub async fn quit_now(self: &Arc<Self>) {
        let rooms =
            match tokio::time::timeout(AGENTS_READ_LIMIT, self.os.app.rooms_with_work()).await {
                Ok(Ok(rooms)) => Ok(rooms),
                Ok(Err(_)) | Err(_) => Err(()),
            };
        if let Some(text) = tray::quit_question(rooms) {
            let panels = Arc::clone(&self.os.panels);
            let yes = tokio::task::spawn_blocking(move || panels.ask_quit(&text))
                .await
                .unwrap_or(false);
            if !yes {
                self.quitting.store(false, Ordering::SeqCst);
                return;
            }
        }
        if self.os.app.holds_exit() {
            // The updater installs: it holds the exit back and starts the
            // app again. Remote access stays until its own stop.
            self.os.app.exit();
            self.quitting.store(false, Ordering::SeqCst);
            return;
        }
        self.end();
        self.os.app.stop_remote().await;
        self.os.app.exit();
    }

    /// The app ends: no more act of the window, the tray or the login item,
    /// and the sleep lock goes. The OS also ends the lock with the process.
    pub fn end(&self) {
        self.engine().end();
        self.os.awake.end();
        self.wake();
    }
}

/// Starts `task` on the runtime of the caller, or on the runtime of Tauri
/// when the caller has none (a click in the menu of the tray runs on the
/// main thread).
fn spawn<F>(task: F)
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    match tokio::runtime::Handle::try_current() {
        Ok(runtime) => drop(runtime.spawn(task)),
        Err(_) => drop(tauri::async_runtime::spawn(task)),
    }
}

// ---------------------------------------------------------------------------
// The agents that work

/// `true` when a member of the room works: the rule of the hold of the
/// updater (`hub/hold.rs`, `working_members`): an active agent (also the
/// moderator) in the state `starting`, `running`, `needs_approval` or
/// `compacting`, or with a delivery `in_turn`.
pub fn room_works(members: &[(MemberKind, bool, MemberState, bool)]) -> bool {
    members.iter().any(|(kind, removed, state, in_turn)| {
        *kind == MemberKind::Agent
            && !removed
            && (*in_turn
                || matches!(
                    state,
                    MemberState::Starting
                        | MemberState::Running
                        | MemberState::NeedsApproval
                        | MemberState::Compacting
                ))
    })
}

/// The count of rooms that are not closed where a member works. It only
/// reads the store.
///
/// # Errors
///
/// The text of a failed read.
pub async fn rooms_with_work(store: &Store) -> Result<usize, String> {
    let mut count = 0;
    for room in store.rooms().await.map_err(|error| error.to_string())? {
        if room.state == RoomState::Closed {
            continue;
        }
        let members = store
            .members(&room.id)
            .await
            .map_err(|error| error.to_string())?;
        let slots = store
            .turn_slots(&room.id)
            .await
            .map_err(|error| error.to_string())?;
        let facts: Vec<_> = members
            .iter()
            .map(|member| {
                (
                    member.kind,
                    member.removed_at.is_some(),
                    member.status.state,
                    slots.contains(&member.id),
                )
            })
            .collect();
        if room_works(&facts) {
            count += 1;
        }
    }
    Ok(count)
}

// ---------------------------------------------------------------------------
// The real OS

struct TauriWindow<R: Runtime>(AppHandle<R>);

impl<R: Runtime> TauriWindow<R> {
    fn window(&self) -> Option<tauri::WebviewWindow<R>> {
        self.0.get_webview_window(crate::MAIN_WINDOW)
    }
}

impl<R: Runtime> WindowOs for TauriWindow<R> {
    fn shown(&self) -> bool {
        // A failed read is "not shown": the app then keeps the window away
        // only by the remote state, and shows it again (review of PR #601).
        self.window().is_some_and(|window| {
            window.is_visible().unwrap_or(false) && !window.is_minimized().unwrap_or(true)
        })
    }

    fn show(&self) {
        let Some(window) = self.window() else {
            return;
        };
        for result in [window.unminimize(), window.show(), window.set_focus()] {
            if let Err(error) = result {
                tracing::warn!(%error, "cannot show the window");
            }
        }
    }

    fn hide(&self) {
        if let Some(window) = self.window()
            && let Err(error) = window.hide()
        {
            tracing::warn!(%error, "cannot hide the window");
        }
    }

    fn minimize(&self) {
        if let Some(window) = self.window()
            && let Err(error) = window.minimize()
        {
            tracing::warn!(%error, "cannot minimize the window");
        }
    }
}

struct TauriPanels<R: Runtime>(AppHandle<R>);

impl<R: Runtime> Panels for TauriPanels<R> {
    fn ask_quit(&self, text: &str) -> bool {
        let product = self.0.package_info().name.clone();
        self.0
            .dialog()
            .message(text)
            .title(tray::quit_text(&product))
            .kind(MessageDialogKind::Warning)
            .buttons(MessageDialogButtons::OkCancelCustom(
                "Quit".to_owned(),
                "Cancel".to_owned(),
            ))
            .blocking_show()
    }

    fn tell(&self, text: &str) {
        let product = self.0.package_info().name.clone();
        let _ = self
            .0
            .dialog()
            .message(text)
            .title(product)
            .kind(MessageDialogKind::Info)
            .buttons(MessageDialogButtons::Ok)
            .blocking_show();
    }
}

struct TauriApp<R: Runtime>(AppHandle<R>);

impl<R: Runtime> TauriApp<R> {
    fn access(&self) -> Option<RemoteAccess> {
        self.0
            .try_state::<RemoteAccess>()
            .map(|access| access.inner().clone())
    }
}

#[async_trait]
impl<R: Runtime> AppParts for TauriApp<R> {
    fn product(&self) -> String {
        self.0.package_info().name.clone()
    }

    fn remote(&self) -> RemoteSeen {
        let Some(access) = self.access() else {
            return RemoteSeen::Closed;
        };
        match access.service() {
            Some(service) => RemoteSeen::of(&service.view()),
            // With no service, the view of the handle is `failed` only when
            // its place is closed (the core stops or did not start).
            None => match access.view().state {
                RemoteState::Failed { .. } => RemoteSeen::Closed,
                _ => RemoteSeen::NotYet,
            },
        }
    }

    fn update_hold(&self) -> bool {
        self.0
            .try_state::<UpdateHold>()
            .is_some_and(|hold| hold.is_on())
    }

    fn off_marked(&self) -> Option<bool> {
        // Not `remote::settings::off_marked`, which fails closed for remote
        // access itself: here a failed read must change nothing.
        let dir = self.data_dir()?;
        dir.join(crate::remote::settings::OFF_FILE)
            .try_exists()
            .ok()
    }

    fn holds_exit(&self) -> bool {
        self.0
            .try_state::<UpdateService>()
            .is_some_and(|service| service.holds_exit())
    }

    async fn rooms_with_work(&self) -> Result<usize, String> {
        let core = self
            .0
            .try_state::<CoreState>()
            .and_then(|state| state.current())
            .ok_or_else(|| "the core is not ready".to_owned())?;
        rooms_with_work(core.store()).await
    }

    async fn stop_remote(&self) {
        if let Some(access) = self.access() {
            let _ = access.stop().await;
        }
    }

    async fn turn_off(&self) {
        let Some(access) = self.access() else {
            return;
        };
        if let Err(error) = access.change(RemoteAccessChange::TurnOff).await {
            tracing::warn!(error = %error.message, "the turn off of the tray did not complete");
        }
    }

    fn cancel_pairing(&self) {
        if let Some(service) = self.access().and_then(|access| access.service()) {
            let _ = service.cancel_pairing();
        }
    }

    fn exit(&self) {
        self.0.exit(0);
    }

    fn data_dir(&self) -> Option<PathBuf> {
        self.0
            .try_state::<CoreState>()
            .and_then(|state| state.current())
            .and_then(|core| core.data_dir().map(std::path::Path::to_path_buf))
    }
}

// ---------------------------------------------------------------------------
// The hooks of `lib.rs`

fn background<R: Runtime>(app: &AppHandle<R>) -> Option<Arc<Background>> {
    app.try_state::<Arc<Background>>()
        .map(|state| Arc::clone(state.inner()))
}

/// The window at the start. The main window starts hidden
/// (`"visible": false` in `tauri.conf.json`), so this is the one call that
/// shows it: at once with no `--hidden`, minimized with `--hidden` where the
/// window only minimizes ([`close::away_mode`]). With `--hidden` elsewhere
/// the loop decides ([`close::hidden_start_step`]). Returns the window of a
/// hidden start for [`Background::new`].
pub fn start_window(window: &dyn WindowOs, hidden: bool, away: Away) -> Option<Away> {
    if !hidden {
        window.show();
        return None;
    }
    tracing::info!("a start with --hidden: the window stays away while remote access is on");
    if away == Away::Minimize {
        window.show();
        window.minimize();
    }
    Some(away)
}

/// The setup of the app: the window by the argument `--hidden`, the tray,
/// the login item and the stay awake (sections 13.1 to 13.3).
pub fn on_setup<R: Runtime>(app: &App<R>) {
    let handle = app.handle().clone();
    let os = std::env::consts::OS;
    let window = Arc::new(TauriWindow(handle.clone()));
    let hidden = start_window(
        window.as_ref(),
        close::hidden_start(std::env::args_os()),
        close::away_mode(os, false),
    );
    let product = app.package_info().name.clone();
    let parts = Os {
        os,
        window,
        tray: Arc::new(TauriTray::new(handle.clone())),
        login: Arc::new(PluginLoginItem(handle.clone())),
        awake: Awake::new(Box::new(KeepAwakeOs::new(&product))),
        panels: Arc::new(TauriPanels(handle.clone())),
        app: Arc::new(TauriApp(handle.clone())),
    };
    let background = Arc::new(Background::new(
        parts,
        hidden.map(|away| (Instant::now(), away)),
    ));
    app.manage(Arc::clone(&background));
    let waker = Arc::clone(&background);
    let _ = handle.listen_any(crate::events::REMOTE_CHANGED, move |_| waker.wake());
    let core_app = handle.clone();
    let core_background = Arc::clone(&background);
    drop(tauri::async_runtime::spawn(async move {
        let phase = match core_app.try_state::<CoreState>() {
            Some(state) => match state.ready().await {
                Ok(_) => CorePhase::Ready,
                Err(_) => CorePhase::Failed,
            },
            None => CorePhase::Failed,
        };
        core_background.set_core(phase);
    }));
    drop(tauri::async_runtime::spawn(background.run()));
}

/// A close request of `window`: [`CloseAction::Hide`] when the window went
/// away (the table of section 13.1).
pub fn on_close<R: Runtime>(window: &Window<R>) -> CloseAction {
    if window.label() != crate::MAIN_WINDOW {
        return CloseAction::Close;
    }
    match background(window.app_handle()) {
        Some(background) => background.close_requested(),
        None => CloseAction::Close,
    }
}

/// Each run event of the app. `lib.rs` calls it before the rule of the end
/// of the core. It stays cheap: it reads only the click on the icon in the
/// Dock, which exists only on macOS (`platform::dock_reopen`).
pub fn on_run_event<R: Runtime>(app: &AppHandle<R>, event: &RunEvent) {
    if let Some(has_visible_windows) = platform::dock_reopen(event) {
        on_reopen(app, has_visible_windows);
    }
}

/// macOS: a click on the icon in the Dock shows the window (section 13.1).
pub fn on_reopen<R: Runtime>(app: &AppHandle<R>, has_visible_windows: bool) {
    if has_visible_windows {
        return;
    }
    if let Some(background) = background(app) {
        background.show_window();
    }
}

/// The app ends (`lib.rs`, at each event of `ends_core`, after the hold of
/// the updater). The sleep lock goes, and the module acts no more.
pub fn on_end<R: Runtime>(app: &AppHandle<R>) {
    if let Some(background) = background(app) {
        background.end();
    }
}

/// A click in the menu of the tray.
fn on_menu<R: Runtime>(app: &AppHandle<R>, id: &str) {
    let Some(background) = background(app) else {
        return;
    };
    match id {
        tray::OPEN_ID => background.show_window(),
        tray::TURN_OFF_ID => background.turn_off(),
        tray::QUIT_ID => background.quit(),
        _ => {}
    }
}

#[cfg(test)]
mod tests;
