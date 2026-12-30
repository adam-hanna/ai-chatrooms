//! Start at login (`docs/design-phone.md`, section 13.2).
//!
//! The login item of the OS starts the app with `--hidden`
//! ([`super::close::HIDDEN_ARG`]). It follows the live state of remote
//! access ([`login_item_wanted`]):
//!
//! - **On**: the login item is there exactly when the checked settings say
//!   "start at login".
//! - **Off, when the app knows it**: no login item. The app knows it after
//!   remote access was `on` or `starting` in this run (a "Turn off" from the
//!   page or from a phone), and when the mark "off" exists (section 9.2).
//! - **Off at the start with no mark**: no change. The service also starts
//!   `off` when the read of the settings takes longer than
//!   `remote::SETTINGS_LIMIT`, and a start at login is the time when the
//!   disk is slowest (review of PR #601, P2-1).
//! - **Starting** and **failed**: no change. A failed read of the key store
//!   is not a choice of the user, so the login item stays as it is; the
//!   settings in the file are not checked then. The same holds while the
//!   updater stops the app (`super`), and after the start of a quit: remote
//!   access then comes back at the next start as the user left it.
//!
//! **When the app writes.** `super::Background` calls [`sync`] only when the
//! wish of this list changes in a run: at the first `on` of a start, and at
//! a later change (`on` with another "start at login", a known `off`). It
//! does not write at each moment of its loop. [`sync`] writes the entry
//! again on each wish "there", so the entry names the program of this
//! copy of the app; it removes the entry only when the OS has one. So the
//! app adds back an entry that the user removed in the OS at the next such
//! change: issue #599 makes the page show what the OS says, and stops that.
//!
//! **Only through [`LoginItem`].** The real one is the plugin
//! `tauri-plugin-autostart`, with its calls from Rust only: the webview
//! gets no permission of it. On macOS it writes a launch agent in
//! `~/Library/LaunchAgents`, on Linux a file in `~/.config/autostart` that
//! names the AppImage file when the app runs as one, and on Windows a value
//! in the `Run` key of the user. It starts no program. The tests give a
//! fake, so no test writes a login entry of the machine.

use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tauri::{AppHandle, Runtime};
use tauri_plugin_autostart::ManagerExt as _;

use aichatrooms_remote::view::RemoteState;

use super::close::HIDDEN_ARG;

/// The name of the login item of a debug build. A dev build never changes
/// the login item of the release build.
pub const DEV_NAME_SUFFIX: &str = " (dev)";

/// The plugin, with the argument of a start at login. `lib.rs` registers
/// it. A debug build has its own name.
pub fn plugin<R: Runtime>(product: &str) -> tauri::plugin::TauriPlugin<R> {
    let name = if cfg!(debug_assertions) {
        format!("{product}{DEV_NAME_SUFFIX}")
    } else {
        product.to_owned()
    };
    tauri_plugin_autostart::Builder::new()
        .args([HIDDEN_ARG])
        .app_name(name)
        .build()
}

/// The login item that the state of remote access wants. `None`: no change.
/// `known_off`: an `off` is a choice of the user (see the module).
pub fn login_item_wanted(
    state: &RemoteState,
    start_at_login: bool,
    known_off: bool,
) -> Option<bool> {
    match state {
        RemoteState::On => Some(start_at_login),
        RemoteState::Off if known_off => Some(false),
        RemoteState::Off | RemoteState::Starting | RemoteState::Failed { .. } => None,
    }
}

/// The login item of the OS for this app.
pub trait LoginItem: Send + Sync {
    /// What the OS says now. The user can remove the entry by hand.
    ///
    /// # Errors
    ///
    /// A text when the OS does not answer.
    fn is_enabled(&self) -> Result<bool, String>;
    /// Writes the entry.
    ///
    /// # Errors
    ///
    /// A text when the OS refuses.
    fn enable(&self) -> Result<(), String>;
    /// Removes the entry. No entry is not an error.
    ///
    /// # Errors
    ///
    /// A text when the OS refuses.
    fn disable(&self) -> Result<(), String>;
}

/// Makes the OS agree with `wanted`. For "there" it writes the entry each
/// time, so that the entry names the program of this copy of the app (an
/// app that moved, or another build); the OS only checks that an entry
/// exists. For "not there" it removes an entry only when the OS has one.
/// Returns `true` when the OS had another state.
///
/// # Errors
///
/// The text of the OS.
pub fn sync(item: &dyn LoginItem, wanted: bool) -> Result<bool, String> {
    let was = item.is_enabled()?;
    if wanted {
        item.enable()?;
    } else if was {
        item.disable()?;
    }
    Ok(was != wanted)
}

/// The longest wait of the loop for a write of the login item. A later
/// answer is only logged, and the loop goes on (review of PR #601, P3-2).
pub const WRITE_LIMIT: Duration = Duration::from_secs(2);

/// A wish for the thread of the login item, with the channel of its answer.
type Wish = (bool, Sender<Result<bool, String>>);

/// The thread of the login item: each [`sync`] runs on it, in the order of
/// the wishes, so a slow answer of the OS never holds the loop longer than
/// [`WRITE_LIMIT`].
pub struct LoginWorker {
    tx: Mutex<Option<Sender<Wish>>>,
    item: Arc<dyn LoginItem>,
}

impl LoginWorker {
    /// Starts the thread for `item`. When the thread does not start, each
    /// wish runs on the caller.
    pub fn new(item: Arc<dyn LoginItem>) -> Self {
        let (tx, rx) = channel::<Wish>();
        let worker = Arc::clone(&item);
        let started = std::thread::Builder::new()
            .name("login-item".to_owned())
            .spawn(move || {
                while let Ok((wanted, reply)) = rx.recv() {
                    let result = sync(worker.as_ref(), wanted);
                    if let Err(std::sync::mpsc::SendError(late)) = reply.send(result) {
                        log_result(wanted, &late, true);
                    }
                }
            });
        let tx = match started {
            Ok(_) => Some(tx),
            Err(error) => {
                tracing::warn!(%error, "the thread of the login item did not start");
                None
            }
        };
        Self {
            tx: Mutex::new(tx),
            item,
        }
    }

    /// Makes the OS agree with `wanted`, and waits at most [`WRITE_LIMIT`]
    /// for the answer. Each answer goes to the log.
    pub fn apply(&self, wanted: bool) {
        let sender = self
            .tx
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let Some(sender) = sender else {
            log_result(wanted, &sync(self.item.as_ref(), wanted), false);
            return;
        };
        let (reply, answer) = channel();
        if sender.send((wanted, reply)).is_err() {
            log_result(wanted, &sync(self.item.as_ref(), wanted), false);
            return;
        }
        match answer.recv_timeout(WRITE_LIMIT) {
            Ok(result) => log_result(wanted, &result, false),
            Err(RecvTimeoutError::Timeout) => tracing::warn!(
                on = wanted,
                "the OS did not answer the write of the login item in time; the app goes on"
            ),
            Err(RecvTimeoutError::Disconnected) => {
                tracing::warn!(on = wanted, "the thread of the login item ended");
            }
        }
    }
}

fn log_result(on: bool, result: &Result<bool, String>, late: bool) {
    match result {
        Ok(true) => tracing::info!(on, late, "the login item of the app changed"),
        Ok(false) => {}
        Err(error) => tracing::warn!(on, late, %error, "the login item of the app did not change"),
    }
}

/// The plugin's manager.
pub struct PluginLoginItem<R: Runtime>(pub AppHandle<R>);

impl<R: Runtime> LoginItem for PluginLoginItem<R> {
    fn is_enabled(&self) -> Result<bool, String> {
        self.0
            .autolaunch()
            .is_enabled()
            .map_err(|error| error.to_string())
    }

    fn enable(&self) -> Result<(), String> {
        self.0
            .autolaunch()
            .enable()
            .map_err(|error| error.to_string())
    }

    fn disable(&self) -> Result<(), String> {
        self.0
            .autolaunch()
            .disable()
            .map_err(|error| error.to_string())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::time::Instant;

    use aichatrooms_remote::view::Reason;

    use super::*;

    /// A login item in memory: no test writes a login entry of the machine.
    #[derive(Clone, Default)]
    pub(crate) struct FakeLoginItem {
        pub(crate) enabled: Arc<Mutex<bool>>,
        pub(crate) calls: Arc<Mutex<Vec<&'static str>>>,
        pub(crate) fail: bool,
        /// A slow OS: each write waits this long.
        pub(crate) delay: Option<Duration>,
    }

    impl FakeLoginItem {
        fn wait(&self) {
            if let Some(delay) = self.delay {
                std::thread::sleep(delay);
            }
        }
    }

    impl LoginItem for FakeLoginItem {
        fn is_enabled(&self) -> Result<bool, String> {
            self.calls.lock().unwrap().push("is_enabled");
            Ok(*self.enabled.lock().unwrap())
        }

        fn enable(&self) -> Result<(), String> {
            self.wait();
            self.calls.lock().unwrap().push("enable");
            if self.fail {
                return Err("refused".to_owned());
            }
            *self.enabled.lock().unwrap() = true;
            Ok(())
        }

        fn disable(&self) -> Result<(), String> {
            self.wait();
            self.calls.lock().unwrap().push("disable");
            if self.fail {
                return Err("refused".to_owned());
            }
            *self.enabled.lock().unwrap() = false;
            Ok(())
        }
    }

    #[test]
    fn the_login_item_follows_the_live_state_of_remote_access() {
        for known_off in [false, true] {
            assert_eq!(
                login_item_wanted(&RemoteState::On, true, known_off),
                Some(true)
            );
            assert_eq!(
                login_item_wanted(&RemoteState::On, false, known_off),
                Some(false)
            );
            assert_eq!(
                login_item_wanted(&RemoteState::Starting, true, known_off),
                None
            );
            let failed = RemoteState::Failed {
                reason: Reason::KeyStoreLocked,
            };
            assert_eq!(login_item_wanted(&failed, false, known_off), None);
        }
        // A known off, also with the mark "off": no login item, also when the
        // claim of the file said "start at login".
        assert_eq!(
            login_item_wanted(&RemoteState::Off, true, true),
            Some(false)
        );
        // An off that can be a slow read of the settings: no change.
        assert_eq!(login_item_wanted(&RemoteState::Off, true, false), None);
    }

    #[test]
    fn a_sync_writes_each_wish_there_and_removes_only_an_entry() {
        let item = FakeLoginItem::default();
        assert_eq!(sync(&item, false), Ok(false));
        assert_eq!(sync(&item, true), Ok(true));
        assert!(*item.enabled.lock().unwrap());
        // An entry exists: it is written again, so it names this program.
        assert_eq!(sync(&item, true), Ok(false));
        assert_eq!(sync(&item, false), Ok(true));
        assert_eq!(
            *item.calls.lock().unwrap(),
            [
                "is_enabled",
                "is_enabled",
                "enable",
                "is_enabled",
                "enable",
                "is_enabled",
                "disable"
            ]
        );
        let refusing = FakeLoginItem {
            fail: true,
            ..FakeLoginItem::default()
        };
        assert_eq!(sync(&refusing, true), Err("refused".to_owned()));
    }

    /// A slow write of the OS holds the caller at most [`WRITE_LIMIT`]; the
    /// write still ends on the thread, and the next wish comes after it.
    #[test]
    fn a_slow_write_holds_the_caller_at_most_the_limit() {
        let item = FakeLoginItem {
            delay: Some(WRITE_LIMIT * 2),
            ..FakeLoginItem::default()
        };
        let worker = LoginWorker::new(Arc::new(item.clone()));
        let start = Instant::now();
        worker.apply(true);
        let waited = start.elapsed();
        assert!(waited >= WRITE_LIMIT, "{waited:?}");
        assert!(waited < WRITE_LIMIT * 2, "{waited:?}");
        assert!(!*item.enabled.lock().unwrap(), "the write still runs");
        let deadline = Instant::now() + WRITE_LIMIT * 4;
        while !*item.enabled.lock().unwrap() {
            assert!(Instant::now() < deadline, "the write never ended");
            std::thread::sleep(Duration::from_millis(10));
        }
        // A fast answer comes back at once.
        let fast = FakeLoginItem::default();
        let worker = LoginWorker::new(Arc::new(fast.clone()));
        worker.apply(true);
        assert!(*fast.enabled.lock().unwrap());
    }
}
