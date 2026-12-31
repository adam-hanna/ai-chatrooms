//! Start at login (`docs/design-phone.md`, section 13.2).
//!
//! The login item of the OS starts the app with `--hidden`
//! ([`super::close::HIDDEN_ARG`]).
//!
//! **The OS is the record (issue #624).** The page shows what the OS says,
//! not what the app wrote: the service of remote access reads the login
//! item when the page reads its state and after each change
//! (`crate::remote::login`). On macOS and Linux the plugin reads only that
//! the file of the entry exists (issue #631).
//!
//! **Only a change of the user writes.** The app writes the login item only
//! for a change of the user: the switch "Start at login", and each "Turn
//! off" and "Reset", from the computer or from a phone (the switch turns off
//! with remote access). No start of the app, no "Turn on", no other
//! setting, no update and no read writes it. So the app never adds again an item that the user removed. This
//! module has no rule of its own: it reads and writes when the service asks.
//!
//! **Only through [`LoginItem`].** The real one is the plugin
//! `tauri-plugin-autostart`, with its calls from Rust only: the webview
//! gets no permission of it. On macOS it writes a launch agent in
//! `~/Library/LaunchAgents`, on Linux a file in `~/.config/autostart` that
//! names the AppImage file when the app runs as one, and on Windows a value
//! in the `Run` key of the user. It starts no program. Each call runs on
//! the thread of [`LoginWorker`], with the time limit [`LIMIT`]. The tests
//! give a fake, so no test writes a login entry of the machine.

use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tauri::{AppHandle, Runtime};
use tauri_plugin_autostart::ManagerExt as _;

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

/// Makes the OS agree with `wanted`. Only a change of the user calls it
/// (see the module). For "there" it writes the entry each time, so that the
/// entry names the program of this copy of the app (an app that moved, or
/// another build); the OS only checks that an entry exists. For "not
/// there" it removes an entry only when the OS has one. Returns `true` when
/// the OS had another state.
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

/// The longest wait for one answer of the OS about the login item. A later
/// answer is only logged (review of PR #601, P3-2).
pub const LIMIT: Duration = Duration::from_secs(2);

/// Why a call of the login item gave no value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoginFault {
    /// No answer in [`LIMIT`], or the thread of the login item ended. A
    /// write can still end later on the thread.
    NoAnswer,
    /// The OS answered with an error.
    Os(String),
}

impl std::fmt::Display for LoginFault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoAnswer => f.write_str("the OS did not answer in time"),
            Self::Os(text) => f.write_str(text),
        }
    }
}

/// One job for the thread of the login item.
enum Job {
    /// What the OS says now.
    Read(Sender<Result<bool, String>>),
    /// [`sync`] with this wish.
    Write(bool, Sender<Result<bool, String>>),
}

/// The thread of the login item: each read and each [`sync`] runs on it, in
/// order, so a slow answer of the OS never holds a caller longer than
/// [`LIMIT`], and a read never comes between the read and the write of one
/// [`sync`].
pub struct LoginWorker {
    tx: Mutex<Option<Sender<Job>>>,
    item: Arc<dyn LoginItem>,
}

impl LoginWorker {
    /// Starts the thread for `item`. When the thread does not start, each
    /// job runs on the caller.
    pub fn new(item: Arc<dyn LoginItem>) -> Self {
        let (tx, rx) = channel::<Job>();
        let worker = Arc::clone(&item);
        let started = std::thread::Builder::new()
            .name("login-item".to_owned())
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    match job {
                        Job::Read(reply) => {
                            let _ = reply.send(worker.is_enabled());
                        }
                        Job::Write(wanted, reply) => {
                            let result = sync(worker.as_ref(), wanted);
                            if let Err(std::sync::mpsc::SendError(late)) = reply.send(result) {
                                log_write(wanted, &late, true);
                            }
                        }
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

    /// What the OS says now, in at most [`LIMIT`].
    ///
    /// # Errors
    ///
    /// [`LoginFault`].
    pub fn read(&self) -> Result<bool, LoginFault> {
        self.run(Job::Read, || self.item.is_enabled())
    }

    /// Makes the OS agree with `wanted` ([`sync`]), in at most [`LIMIT`].
    /// Each answer goes to the log, also a late one. Returns `true` when
    /// the OS had another state.
    ///
    /// # Errors
    ///
    /// [`LoginFault`]: after [`LoginFault::NoAnswer`] the write can still
    /// end on the thread.
    pub fn write(&self, wanted: bool) -> Result<bool, LoginFault> {
        let result = self.run(
            |reply| Job::Write(wanted, reply),
            || sync(self.item.as_ref(), wanted),
        );
        log_write(wanted, &result, false);
        result
    }

    fn run(
        &self,
        job: impl FnOnce(Sender<Result<bool, String>>) -> Job,
        here: impl FnOnce() -> Result<bool, String>,
    ) -> Result<bool, LoginFault> {
        let sender = self
            .tx
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let Some(sender) = sender else {
            return here().map_err(LoginFault::Os);
        };
        let (reply, answer) = channel();
        if sender.send(job(reply)).is_err() {
            return here().map_err(LoginFault::Os);
        }
        match answer.recv_timeout(LIMIT) {
            Ok(result) => result.map_err(LoginFault::Os),
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {
                Err(LoginFault::NoAnswer)
            }
        }
    }
}

fn log_write<E: std::fmt::Display>(on: bool, result: &Result<bool, E>, late: bool) {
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

    use super::*;

    /// A login item in memory: no test writes a login entry of the machine.
    #[derive(Clone, Default)]
    pub(crate) struct FakeLoginItem {
        pub(crate) enabled: Arc<Mutex<bool>>,
        pub(crate) calls: Arc<Mutex<Vec<&'static str>>>,
        pub(crate) fail: bool,
        /// The OS does not answer a read.
        pub(crate) fail_read: bool,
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
            if self.fail_read {
                return Err("no answer".to_owned());
            }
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

    /// A slow write of the OS holds the caller at most [`LIMIT`]; the write
    /// still ends on the thread, and a read waits for it, so a read never
    /// comes between the read and the write of one [`sync`].
    #[test]
    fn a_slow_write_holds_the_caller_at_most_the_limit() {
        let item = FakeLoginItem {
            delay: Some(LIMIT * 2),
            ..FakeLoginItem::default()
        };
        let worker = LoginWorker::new(Arc::new(item.clone()));
        let start = Instant::now();
        assert_eq!(worker.write(true), Err(LoginFault::NoAnswer));
        let waited = start.elapsed();
        assert!(waited >= LIMIT, "{waited:?}");
        assert!(waited < LIMIT * 2, "{waited:?}");
        assert!(!*item.enabled.lock().unwrap(), "the write still runs");
        // The read comes after the write on the thread.
        let deadline = Instant::now() + LIMIT * 4;
        loop {
            if worker.read() == Ok(true) {
                break;
            }
            assert!(Instant::now() < deadline, "the write never ended");
            std::thread::sleep(Duration::from_millis(10));
        }
        // A fast answer comes back at once.
        let fast = FakeLoginItem::default();
        let worker = LoginWorker::new(Arc::new(fast.clone()));
        assert_eq!(worker.write(true), Ok(true));
        assert_eq!(worker.read(), Ok(true));
        assert_eq!(worker.write(false), Ok(true));
        assert_eq!(worker.read(), Ok(false));
        assert_eq!(
            *fast.calls.lock().unwrap(),
            [
                "is_enabled",
                "enable",
                "is_enabled",
                "is_enabled",
                "disable",
                "is_enabled"
            ]
        );
    }

    /// An OS that does not answer a read: the worker gives its text.
    #[test]
    fn a_read_that_fails_gives_the_text_of_the_os() {
        let item = FakeLoginItem {
            fail_read: true,
            ..FakeLoginItem::default()
        };
        let worker = LoginWorker::new(Arc::new(item.clone()));
        assert_eq!(worker.read(), Err(LoginFault::Os("no answer".to_owned())));
        assert_eq!(*item.calls.lock().unwrap(), ["is_enabled"]);
    }
}
