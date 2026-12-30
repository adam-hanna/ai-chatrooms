//! "Keep the computer awake" (`docs/design-phone.md`, section 13.3).
//!
//! **The rule.** [`wants_awake`]: only while remote access is on, then by
//! the setting: "Never", "While remote access is on", or "While agents work"
//! (the default: at least one member is in a turn, with [`AGENTS_TAIL`]
//! after the last one). It follows the live state of the core: a "Turn off"
//! from the page or from a phone, a failed start, the stop of the updater
//! and the end of the app each release the lock.
//!
//! **Idle sleep only.** The crate `keepawake` 0.6.1 with `display(false)`,
//! `idle(true)` and `sleep(false)` on each system ([`OPTIONS`]): the
//! computer does not sleep when it is idle, the screen still sleeps, and a
//! sleep that the user asks for (the menu, the power button, a closed lid)
//! still comes (review of PR #601, P2-3). What each option is, read in the
//! source of `keepawake` 0.6.1:
//!
//! | Option | macOS | Windows | Linux |
//! | --- | --- | --- | --- |
//! | `display` | assertion `PreventUserIdleDisplaySleep` | `ES_DISPLAY_REQUIRED` | `org.freedesktop.ScreenSaver.Inhibit` |
//! | `idle` | assertion `PreventUserIdleSystemSleep` | `ES_SYSTEM_REQUIRED` | logind lock `idle`, mode `block` |
//! | `sleep` | assertion `PreventSystemSleep` | `ES_AWAYMODE_REQUIRED` | logind lock `sleep`, mode `block` |
//!
//! A logind lock `sleep` in the mode `block` also holds a suspend from the
//! menu of the desktop, so the app does not take it. The lock `idle` is
//! weaker: logind gives it to the desktop as a hint, and a desktop that
//! does not read it (`docs/design-phone.md`, section 24) can still suspend
//! an idle computer.
//!
//! **Each lock ends with the process, also at a crash.** macOS: an IOKit
//! power assertion, which the OS releases when the process ends. Windows:
//! `SetThreadExecutionState` on the thread of [`Awake`]; the state belongs
//! to that thread and ends with it. Linux: the lock of logind is an open
//! file descriptor, which the kernel closes when the process ends.
//!
//! **One thread owns the lock.** The Linux calls block on D-Bus, and the
//! Windows state belongs to one thread. So [`Awake`] makes each OS call on
//! its own thread, in the order of the decisions (as `vibe-code` does). A
//! failed take is only a log line: it never stops remote access.

use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use aichatrooms_remote::view::StayAwake;

/// "While agents work": the time after the last turn (section 13.3).
pub const AGENTS_TAIL: Duration = Duration::from_secs(120);

/// The rule of section 13.3. `remote_on` is `true` only in the state `on`.
/// `last_work` is the last time that a member was seen in a turn.
pub fn wants_awake(
    setting: StayAwake,
    remote_on: bool,
    last_work: Option<Instant>,
    now: Instant,
) -> bool {
    if !remote_on {
        return false;
    }
    match setting {
        StayAwake::Never => false,
        StayAwake::WhileRemoteAccessIsOn => true,
        StayAwake::WhileAgentsWork => {
            last_work.is_some_and(|last| now.saturating_duration_since(last) < AGENTS_TAIL)
        }
    }
}

/// The sleep lock of the OS. The app's is [`KeepAwakeOs`]; the tests record
/// the calls, so no test holds a lock of the machine.
pub trait Inhibitor: Send {
    /// Takes the lock.
    ///
    /// # Errors
    ///
    /// A text when the OS refuses.
    fn take(&mut self) -> Result<(), String>;
    /// Releases the lock. It does nothing with no lock.
    fn release(&mut self);
}

/// The options of `keepawake` on each system: `(display, idle, sleep)`.
pub const OPTIONS: (bool, bool, bool) = (false, true, false);

/// The crate `keepawake`: the idle sleep of the system, never the screen.
pub struct KeepAwakeOs {
    product: String,
    held: Option<keepawake::KeepAwake>,
}

impl KeepAwakeOs {
    pub fn new(product: &str) -> Self {
        Self {
            product: product.to_owned(),
            held: None,
        }
    }
}

impl Inhibitor for KeepAwakeOs {
    fn take(&mut self) -> Result<(), String> {
        if self.held.is_some() {
            return Ok(());
        }
        let (display, idle, sleep) = OPTIONS;
        let held = keepawake::Builder::default()
            .display(display)
            .idle(idle)
            .sleep(sleep)
            .reason("Remote access is on")
            .app_name(self.product.clone())
            .app_reverse_domain("dev.aichatrooms.app")
            .create()
            .map_err(|error| error.to_string())?;
        self.held = Some(held);
        Ok(())
    }

    fn release(&mut self) {
        // The drop of the guard is the release.
        self.held = None;
    }
}

/// One decision, in the order it was made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Msg {
    Take,
    Release,
}

/// The thread of the lock.
pub struct Awake {
    tx: Mutex<Option<Sender<Msg>>>,
    held: Arc<Mutex<bool>>,
}

impl Awake {
    /// Starts the thread with `inhibitor`. Nothing is asked of the OS until
    /// the first take. When the thread does not start, each call does
    /// nothing, and the log says so.
    pub fn new(mut inhibitor: Box<dyn Inhibitor>) -> Self {
        let (tx, rx) = channel::<Msg>();
        let held = Arc::new(Mutex::new(false));
        let shared = Arc::clone(&held);
        let started = std::thread::Builder::new()
            .name("keep-awake".into())
            .spawn(move || {
                for msg in rx {
                    let now_held = match msg {
                        Msg::Take => match inhibitor.take() {
                            Ok(()) => {
                                tracing::info!("the computer stays awake for remote access");
                                true
                            }
                            Err(error) => {
                                tracing::warn!(%error, "the computer cannot stay awake");
                                false
                            }
                        },
                        Msg::Release => {
                            inhibitor.release();
                            tracing::info!("the computer can sleep again");
                            false
                        }
                    };
                    *shared.lock().unwrap_or_else(PoisonError::into_inner) = now_held;
                }
                // The channel closed: the end of the app.
                inhibitor.release();
            });
        let tx = match started {
            Ok(_) => Some(tx),
            Err(error) => {
                tracing::warn!(%error, "the thread of \"keep awake\" did not start");
                None
            }
        };
        Self {
            tx: Mutex::new(tx),
            held,
        }
    }

    /// Takes or releases the lock. Never waits for the OS.
    pub fn set(&self, on: bool) {
        let tx = self.tx.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(tx) = tx.as_ref() {
            let _ = tx.send(if on { Msg::Take } else { Msg::Release });
        }
    }

    /// `true` while the OS holds the lock for the app.
    pub fn held(&self) -> bool {
        *self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The end of the app: a release, then the thread ends. Later calls do
    /// nothing.
    pub fn end(&self) {
        let mut tx = self.tx.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(tx) = tx.take() {
            let _ = tx.send(Msg::Release);
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::thread::ThreadId;

    use super::*;

    /// Each call, with the thread it was made on.
    #[derive(Clone, Default)]
    pub(crate) struct Recorder {
        pub(crate) calls: Arc<Mutex<Vec<(&'static str, ThreadId)>>>,
        pub(crate) fail: bool,
    }

    impl Recorder {
        pub(crate) fn names(&self) -> Vec<&'static str> {
            self.calls.lock().unwrap().iter().map(|(n, _)| *n).collect()
        }

        /// Waits until the thread made `n` calls.
        pub(crate) fn wait_for(&self, n: usize) -> Vec<&'static str> {
            let deadline = Instant::now() + Duration::from_secs(10);
            while self.calls.lock().unwrap().len() < n {
                assert!(
                    Instant::now() < deadline,
                    "only {:?} after a wait for {n}",
                    self.names()
                );
                std::thread::sleep(Duration::from_millis(5));
            }
            self.names()
        }
    }

    impl Inhibitor for Recorder {
        fn take(&mut self) -> Result<(), String> {
            self.calls
                .lock()
                .unwrap()
                .push(("take", std::thread::current().id()));
            if self.fail {
                Err("logind does not answer".into())
            } else {
                Ok(())
            }
        }

        fn release(&mut self) {
            self.calls
                .lock()
                .unwrap()
                .push(("release", std::thread::current().id()));
        }
    }

    #[test]
    fn the_rule_holds_only_while_remote_access_is_on() {
        let now = Instant::now();
        for setting in [
            StayAwake::Never,
            StayAwake::WhileAgentsWork,
            StayAwake::WhileRemoteAccessIsOn,
        ] {
            assert!(!wants_awake(setting, false, Some(now), now), "{setting:?}");
        }
        assert!(!wants_awake(StayAwake::Never, true, Some(now), now));
        assert!(wants_awake(
            StayAwake::WhileRemoteAccessIsOn,
            true,
            None,
            now
        ));
    }

    /// "Agents work": a member in a turn, with 2 minutes after the last one.
    #[test]
    fn while_agents_work_holds_two_minutes_after_the_last_turn() {
        let start = Instant::now();
        let setting = StayAwake::WhileAgentsWork;
        assert!(!wants_awake(setting, true, None, start));
        assert!(wants_awake(setting, true, Some(start), start));
        let almost = start + AGENTS_TAIL - Duration::from_millis(1);
        assert!(wants_awake(setting, true, Some(start), almost));
        assert!(!wants_awake(
            setting,
            true,
            Some(start),
            start + AGENTS_TAIL
        ));
    }

    #[test]
    fn the_calls_run_on_the_thread_of_the_lock_in_order() {
        let rec = Recorder::default();
        let awake = Awake::new(Box::new(rec.clone()));
        for on in [true, false, true, false] {
            awake.set(on);
        }
        assert_eq!(rec.wait_for(4), ["take", "release", "take", "release"]);
        let me = std::thread::current().id();
        assert!(rec.calls.lock().unwrap().iter().all(|(_, t)| *t != me));
    }

    #[test]
    fn the_end_releases_the_lock_and_later_calls_do_nothing() {
        let rec = Recorder::default();
        let awake = Awake::new(Box::new(rec.clone()));
        awake.set(true);
        awake.end();
        // The release of `end`, then the release when the channel closes.
        assert_eq!(rec.wait_for(3), ["take", "release", "release"]);
        awake.set(true);
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(rec.names(), ["take", "release", "release"]);
        assert!(!awake.held());
    }

    #[test]
    fn the_lock_holds_only_the_idle_sleep_on_each_system() {
        // (display, idle, sleep): the screen sleeps, a sleep that the user
        // asks for comes, an idle sleep does not.
        assert_eq!(OPTIONS, (false, true, false));
    }

    #[test]
    fn a_failed_take_holds_nothing() {
        let rec = Recorder {
            fail: true,
            ..Recorder::default()
        };
        let awake = Awake::new(Box::new(rec.clone()));
        awake.set(true);
        rec.wait_for(1);
        std::thread::sleep(Duration::from_millis(20));
        assert!(!awake.held());
    }
}
