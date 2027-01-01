//! The OS side of remote access: the panels of the OS and the desktop
//! notifications (`docs/design-phone.md`, sections 8.2 and 9.7).
//!
//! **The questions are not in the webview (section 8.2).** The core opens
//! each question itself, with the dialog plugin, from Rust: the pairing
//! question, "Turn on remote access?" and "Reset remote access?". No Tauri
//! command, no bus tool, no argument, no variable and no link can answer.
//! [`RemoteOs`] is the trait; [`TauriOs`] is the app; the tests give a
//! stand-in, so no test opens a real panel.
//!
//! **The signals of section 9.7.** They do not stop a program, but they make
//! a change visible: a notification at each start with remote access on
//! (the switches of the notification settings do not turn it off), and a
//! notification at the first connection of each phone. The log has one line
//! at the level info for each change of the list and each first connection,
//! with the short key of the phone and no other data.
//!
//! No text of this module holds a key, a secret or a pairing text.

use std::sync::Arc;

use tauri::{AppHandle, Runtime};
use tauri_plugin_dialog::{DialogExt as _, MessageDialogButtons, MessageDialogKind};
use tauri_plugin_notification::NotificationExt as _;

pub use crate::background::autostart::LoginFault;
use crate::background::autostart::{LoginWorker, PluginLoginItem};

/// The answer of a panel. Each fault, a closed panel and a panel that the
/// app cannot open are [`Answer::DoNotAllow`]: fail closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Allow,
    DoNotAllow,
}

/// The OS side of remote access. Each call can wait for the user, so the
/// service calls it only in a blocking task with no lock held.
pub trait RemoteOs: Send + Sync + 'static {
    /// The pairing question (section 8.1, step 5).
    fn ask_pairing(&self, phone_name: &str, digits: &str) -> Answer;

    /// "Turn on remote access?" (section 8.2), with `warning`, the warning
    /// of section 19.3 for this system ([`system_warning`]).
    fn ask_turn_on(&self, warning: Option<&str>) -> Answer;

    /// "Reset remote access?" (section 9.2).
    fn ask_reset(&self) -> Answer;

    /// A panel with one button: a late "Allow" did nothing (section 8.2).
    fn tell(&self, text: &str);

    /// One desktop notification (section 9.7). A failure is only logged.
    fn notify(&self, text: &str);

    /// What the OS says about the login item of the app (section 13.2;
    /// issue #624). `None`: this side has no login item (a test of another
    /// subject). `Some(Err)`: no value.
    fn login_item(&self) -> Option<Result<bool, LoginFault>> {
        None
    }

    /// Adds (`true`) or removes the login item. Only a change of the user
    /// calls it: the switch "Start at login", "Turn off" (from the computer
    /// or from a phone) and "Reset". `None`: this side has no login item.
    fn set_login_item(&self, on: bool) -> Option<Result<(), LoginFault>> {
        let _ = on;
        None
    }
}

/// The title of each panel.
pub const TITLE: &str = "Remote access";

/// The button that lets a phone in.
pub const ALLOW: &str = "Allow";

/// The default button of each question (section 8.2).
pub const DO_NOT_ALLOW: &str = "Do not allow";

/// The text of the pairing question (section 8.1, step 5). The name is
/// quoted text after the clean-up of `pairing::clean_name`.
pub fn pairing_question(phone_name: &str, digits: &str) -> String {
    format!(
        "A phone asks to pair with this computer: \"{phone_name}\".\n\n\
         Number: {digits}\n\n\
         Allow only when your phone shows the same number. If your phone shows \
         an error or no number, choose Do not allow.\n\n\
         A paired phone can do almost all that you can do at this computer. \
         Pair only your own phone."
    )
}

/// The general words of the warning of section 19.3, for a catalog with no
/// text `remoteNote` (issue #598). This module has no provider name (section
/// 4.2): the CLIs whose allowed commands run with no sandbox are named by
/// the catalog, and [`other_system_warning`] puts their texts in.
pub const OTHER_SYSTEM_GENERAL: &str = "On this system, a program that runs as your user can \
     turn on remote access and let in a device of its choice. An agent is such a program when \
     it runs a command with no sandbox: on Full auto, after 'Allow once' or an 'Always allow' \
     rule, and each allowed command of an agent whose CLI runs allowed commands with no \
     sandbox. The app tells you at each start which phones are paired.";

/// The warning of section 19.3 on Windows and Linux, with the texts
/// `remoteNote` of the catalog (`notes`, issue #598): each one names the
/// allowed commands of one CLI that run with no sandbox. With no note, the
/// general words ([`OTHER_SYSTEM_GENERAL`]).
pub fn other_system_warning(notes: &[String]) -> String {
    let notes: Vec<&str> = notes
        .iter()
        .map(|note| note.trim())
        .filter(|note| !note.is_empty())
        .collect();
    if notes.is_empty() {
        return OTHER_SYSTEM_GENERAL.to_owned();
    }
    let mut cases = vec![
        "on Full auto",
        "after 'Allow once' or an 'Always allow' rule",
    ];
    cases.extend(notes);
    let last = cases.pop().unwrap_or_default();
    format!(
        "On this system, a program that runs as your user can turn on remote access and let \
         in a device of its choice. An agent is such a program when it runs a command with no \
         sandbox: {}, and {last}. The app tells you at each start which phones are paired.",
        cases.join(", ")
    )
}

/// The warning of section 19.3 for the system `os` (the value of
/// `std::env::consts::OS`): `None` on macOS, else
/// [`other_system_warning`]. The settings page and the question "Turn on
/// remote access?" show this one text.
pub fn system_warning(os: &str, notes: &[String]) -> Option<String> {
    (os != "macos").then(|| other_system_warning(notes))
}

/// The text of "Turn on remote access?" with `warning`, the warning of
/// [`system_warning`].
pub fn turn_on_question(warning: Option<&str>) -> String {
    // The sentences of section 19.3.
    let mut text = String::from(
        "Turn on remote access?\n\n\
         A paired phone can do almost all that you can do at this computer. \
         Pair only your own phone.\n\n\
         The company that runs the relay can see your IP address and when you \
         use the app, but not what you write. A relay that does not follow its \
         protocol can also show all the IP addresses of this computer, also \
         those of your local network, to a device of its choice.\n\n\
         While remote access is on, a device that knows the address of this \
         computer in the app can find its IP addresses. A removed phone and a \
         person who saw the QR code know this address.",
    );
    if let Some(warning) = warning {
        text.push_str("\n\n");
        text.push_str(warning);
    }
    text
}

/// The text of "Reset remote access?" (section 9.2).
pub const RESET_QUESTION: &str = "Reset remote access?\n\n\
     The app makes a new key and forgets each paired phone. Each phone must pair again.";

/// The text when a late "Allow" did nothing (section 8.2).
pub const LATE_ALLOW: &str = "The phone was not paired: the code ended, or the phone \
     went away before your answer. Pair the phone again.";

/// The notification at each start with remote access on (section 9.7).
/// `newest` is the name and the date of the newest phone.
pub fn start_notice(phones: usize, newest: Option<(&str, &str)>) -> String {
    match newest {
        Some((name, date)) => format!(
            "Remote access is on. Paired phones: {phones}. The newest: {name}, paired on {date}."
        ),
        None => format!("Remote access is on. Paired phones: {phones}."),
    }
}

/// The notification at the first connection of a phone (section 9.7).
pub fn first_connection_notice(name: &str) -> String {
    format!("{name} connected for the first time.")
}

/// The date `YYYY-MM-DD` (UTC) of a time in milliseconds since the Unix
/// epoch.
pub fn date_of(millis: i64) -> String {
    let days = millis.div_euclid(86_400_000);
    // The civil date from a day count (H. Hinnant, "chrono-compatible
    // low-level date algorithms").
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

/// The OS side of the app: the dialog plugin, the notification plugin and
/// the login item (`crate::background::autostart`). The webview has no
/// permission of these plugins.
pub struct TauriOs<R: Runtime> {
    app: AppHandle<R>,
    login: LoginWorker,
}

impl<R: Runtime> TauriOs<R> {
    pub fn new(app: AppHandle<R>) -> Self {
        Self {
            login: LoginWorker::new(Arc::new(PluginLoginItem(app.clone()))),
            app,
        }
    }

    fn ask(&self, text: String, kind: MessageDialogKind) -> Answer {
        let allowed = self
            .app
            .dialog()
            .message(text)
            .title(TITLE)
            .kind(kind)
            .buttons(MessageDialogButtons::OkCancelCustom(
                ALLOW.to_owned(),
                DO_NOT_ALLOW.to_owned(),
            ))
            .blocking_show();
        if allowed {
            Answer::Allow
        } else {
            Answer::DoNotAllow
        }
    }
}

impl<R: Runtime> RemoteOs for TauriOs<R> {
    fn ask_pairing(&self, phone_name: &str, digits: &str) -> Answer {
        self.ask(
            pairing_question(phone_name, digits),
            MessageDialogKind::Warning,
        )
    }

    fn ask_turn_on(&self, warning: Option<&str>) -> Answer {
        self.ask(turn_on_question(warning), MessageDialogKind::Warning)
    }

    fn ask_reset(&self) -> Answer {
        self.ask(RESET_QUESTION.to_owned(), MessageDialogKind::Warning)
    }

    fn tell(&self, text: &str) {
        let _ = self
            .app
            .dialog()
            .message(text)
            .title(TITLE)
            .kind(MessageDialogKind::Info)
            .buttons(MessageDialogButtons::Ok)
            .blocking_show();
    }

    fn notify(&self, text: &str) {
        if let Err(error) = self.app.notification().builder().body(text).show() {
            tracing::warn!(%error, "the notification of remote access was not shown");
        }
    }

    fn login_item(&self) -> Option<Result<bool, LoginFault>> {
        Some(self.login.read())
    }

    fn set_login_item(&self, on: bool) -> Option<Result<(), LoginFault>> {
        Some(self.login.write(on).map(|_| ()))
    }
}

// ---------------------------------------------------------------------------
// The stand-in of the tests

#[cfg(any(test, feature = "test-support"))]
pub use stand_in::{LoginCall, OsCall, ScriptedOs};

/// The OS of a test: scripted answers, and a record of each call. No test
/// opens a real panel (section 8.2).
#[cfg(any(test, feature = "test-support"))]
mod stand_in {
    use std::sync::{Condvar, Mutex, PoisonError};
    use std::time::Duration;

    use super::{Answer, LoginFault, RemoteOs};

    /// One call of the OS side.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum OsCall {
        AskPairing { phone_name: String, digits: String },
        AskTurnOn,
        AskReset,
        Tell(String),
        Notify(String),
    }

    /// One call of the login item (section 13.2). Apart from [`OsCall`], so
    /// that a test of the panels sees the same calls as before issue #624.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum LoginCall {
        Read,
        Write(bool),
    }

    /// The login item of a test: no test touches a login item of the
    /// machine.
    #[derive(Debug, Default)]
    struct Login {
        on: bool,
        /// The OS does not answer a read.
        fails: bool,
        /// The OS refuses each write; a read still answers.
        refuses_writes: bool,
        /// Each write gets no answer in time (the write does not happen).
        writes_get_no_answer: bool,
        /// A write of this value waits until [`ScriptedOs::release_login`].
        hold_write: Option<bool>,
        /// The next read takes its value, then waits until
        /// [`ScriptedOs::release_login`].
        hold_next_read: bool,
        /// A read waits now.
        read_held: bool,
        calls: Vec<LoginCall>,
    }

    #[derive(Debug)]
    struct Script {
        pairing: Answer,
        turn_on: Answer,
        reset: Answer,
        /// While set, the pairing question waits for [`ScriptedOs::release`].
        hold: bool,
        /// While set, the question of "Reset" waits for
        /// [`ScriptedOs::release`], as an open panel does.
        hold_reset: bool,
        /// While set, the question of "Turn on" waits for
        /// [`ScriptedOs::release`].
        hold_turn_on: bool,
        released: Option<Answer>,
    }

    /// Answers "Allow" to each question unless the test says otherwise.
    #[derive(Debug)]
    pub struct ScriptedOs {
        script: Mutex<Script>,
        wake: Condvar,
        calls: Mutex<Vec<OsCall>>,
        turn_on_warnings: Mutex<Vec<Option<String>>>,
        login: Mutex<Login>,
        login_wake: Condvar,
    }

    /// The most time that a held pairing question waits. Then it answers
    /// "Do not allow".
    const HOLD_LIMIT: Duration = Duration::from_secs(20);

    impl Default for ScriptedOs {
        fn default() -> Self {
            Self {
                script: Mutex::new(Script {
                    pairing: Answer::Allow,
                    turn_on: Answer::Allow,
                    reset: Answer::Allow,
                    hold: false,
                    hold_reset: false,
                    hold_turn_on: false,
                    released: None,
                }),
                wake: Condvar::new(),
                calls: Mutex::new(Vec::new()),
                turn_on_warnings: Mutex::new(Vec::new()),
                login: Mutex::new(Login::default()),
                login_wake: Condvar::new(),
            }
        }
    }

    impl ScriptedOs {
        pub fn new() -> Self {
            Self::default()
        }

        pub fn answer_pairing(&self, answer: Answer) {
            self.lock().pairing = answer;
        }

        pub fn answer_turn_on(&self, answer: Answer) {
            self.lock().turn_on = answer;
        }

        pub fn answer_reset(&self, answer: Answer) {
            self.lock().reset = answer;
        }

        /// The next pairing questions wait until [`ScriptedOs::release`].
        pub fn hold_pairing(&self) {
            let mut script = self.lock();
            script.hold = true;
            script.released = None;
        }

        /// The next questions of "Reset" wait until [`ScriptedOs::release`].
        pub fn hold_reset(&self) {
            let mut script = self.lock();
            script.hold_reset = true;
            script.released = None;
        }

        /// The next questions of "Turn on" wait until
        /// [`ScriptedOs::release`].
        pub fn hold_turn_on(&self) {
            let mut script = self.lock();
            script.hold_turn_on = true;
            script.released = None;
        }

        /// Answers each held question with `answer`.
        pub fn release(&self, answer: Answer) {
            let mut script = self.lock();
            script.hold = false;
            script.hold_reset = false;
            script.hold_turn_on = false;
            script.released = Some(answer);
            self.wake.notify_all();
        }

        /// The warning of each question "Turn on" so far, in order.
        pub fn turn_on_warnings(&self) -> Vec<Option<String>> {
            self.turn_on_warnings
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        }

        /// The login item as the user left it in the settings of the OS.
        pub fn set_login_item_by_hand(&self, on: bool) {
            self.login_lock().on = on;
        }

        /// The login item as the OS has it now.
        pub fn login_item_now(&self) -> bool {
            self.login_lock().on
        }

        /// While set, the OS answers no read of the login item.
        pub fn fail_login_item(&self, fails: bool) {
            self.login_lock().fails = fails;
        }

        /// While set, the OS refuses each write of the login item; a read
        /// still answers.
        pub fn refuse_login_writes(&self, refuses: bool) {
            self.login_lock().refuses_writes = refuses;
        }

        /// While set, each write gets no answer in time, and the login item
        /// does not change.
        pub fn login_writes_get_no_answer(&self, no_answer: bool) {
            self.login_lock().writes_get_no_answer = no_answer;
        }

        /// The next writes of `on` wait until [`ScriptedOs::release_login`]
        /// (at most [`HOLD_LIMIT`]). The call shows in
        /// [`ScriptedOs::login_calls`] when it starts to wait.
        pub fn hold_login_writes_of(&self, on: bool) {
            self.login_lock().hold_write = Some(on);
        }

        /// The next read takes the value of the login item now, then waits
        /// until [`ScriptedOs::release_login`] (at most [`HOLD_LIMIT`]).
        pub fn hold_next_login_read(&self) {
            self.login_lock().hold_next_read = true;
        }

        /// Ends each hold of the login item.
        pub fn release_login(&self) {
            let mut login = self.login_lock();
            login.hold_write = None;
            login.hold_next_read = false;
            login.read_held = false;
            self.login_wake.notify_all();
        }

        /// Each call of the login item so far.
        pub fn login_calls(&self) -> Vec<LoginCall> {
            self.login_lock().calls.clone()
        }

        /// Each write of the login item so far.
        pub fn login_writes(&self) -> Vec<bool> {
            self.login_lock()
                .calls
                .iter()
                .filter_map(|call| match call {
                    LoginCall::Write(on) => Some(*on),
                    LoginCall::Read => None,
                })
                .collect()
        }

        fn login_lock(&self) -> std::sync::MutexGuard<'_, Login> {
            self.login.lock().unwrap_or_else(PoisonError::into_inner)
        }

        /// Each call so far.
        pub fn calls(&self) -> Vec<OsCall> {
            self.calls
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        }

        fn record(&self, call: OsCall) {
            self.calls
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(call);
        }

        fn lock(&self) -> std::sync::MutexGuard<'_, Script> {
            self.script.lock().unwrap_or_else(PoisonError::into_inner)
        }
    }

    impl RemoteOs for ScriptedOs {
        fn ask_pairing(&self, phone_name: &str, digits: &str) -> Answer {
            self.record(OsCall::AskPairing {
                phone_name: phone_name.to_owned(),
                digits: digits.to_owned(),
            });
            let script = self.lock();
            if !script.hold {
                return script.pairing;
            }
            let (script, _) = self
                .wake
                .wait_timeout_while(script, HOLD_LIMIT, |script| script.hold)
                .unwrap_or_else(PoisonError::into_inner);
            script.released.unwrap_or(Answer::DoNotAllow)
        }

        fn ask_turn_on(&self, warning: Option<&str>) -> Answer {
            self.record(OsCall::AskTurnOn);
            self.turn_on_warnings
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(warning.map(str::to_owned));
            let script = self.lock();
            if !script.hold_turn_on {
                return script.turn_on;
            }
            let (script, _) = self
                .wake
                .wait_timeout_while(script, HOLD_LIMIT, |script| script.hold_turn_on)
                .unwrap_or_else(PoisonError::into_inner);
            script.released.unwrap_or(Answer::DoNotAllow)
        }

        fn ask_reset(&self) -> Answer {
            self.record(OsCall::AskReset);
            let script = self.lock();
            if !script.hold_reset {
                return script.reset;
            }
            let (script, _) = self
                .wake
                .wait_timeout_while(script, HOLD_LIMIT, |script| script.hold_reset)
                .unwrap_or_else(PoisonError::into_inner);
            script.released.unwrap_or(Answer::DoNotAllow)
        }

        fn tell(&self, text: &str) {
            self.record(OsCall::Tell(text.to_owned()));
        }

        fn notify(&self, text: &str) {
            self.record(OsCall::Notify(text.to_owned()));
        }

        fn login_item(&self) -> Option<Result<bool, LoginFault>> {
            let mut login = self.login_lock();
            login.calls.push(LoginCall::Read);
            let answer = if login.fails {
                Err(LoginFault::NoAnswer)
            } else {
                Ok(login.on)
            };
            if login.hold_next_read {
                login.hold_next_read = false;
                login.read_held = true;
                let _ = self
                    .login_wake
                    .wait_timeout_while(login, HOLD_LIMIT, |login| login.read_held)
                    .unwrap_or_else(PoisonError::into_inner);
            }
            Some(answer)
        }

        fn set_login_item(&self, on: bool) -> Option<Result<(), LoginFault>> {
            let mut login = self.login_lock();
            login.calls.push(LoginCall::Write(on));
            if login.hold_write == Some(on) {
                login = self
                    .login_wake
                    .wait_timeout_while(login, HOLD_LIMIT, |login| login.hold_write == Some(on))
                    .unwrap_or_else(PoisonError::into_inner)
                    .0;
            }
            Some(if login.refuses_writes {
                Err(LoginFault::Os("refused".to_owned()))
            } else if login.writes_get_no_answer {
                Err(LoginFault::NoAnswer)
            } else {
                login.on = on;
                Ok(())
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_date_of_a_time_is_its_utc_day() {
        assert_eq!(date_of(0), "1970-01-01");
        assert_eq!(date_of(951_782_400_000), "2000-02-29");
        assert_eq!(date_of(1_798_718_400_000), "2026-12-31");
    }

    #[test]
    fn the_warning_of_19_3_is_only_for_windows_and_linux() {
        let notes = ["each allowed command of a P agent".to_owned()];
        assert_eq!(system_warning("macos", &notes), None);
        for os in ["windows", "linux", "freebsd"] {
            let warning = system_warning(os, &notes).unwrap();
            assert_eq!(warning, other_system_warning(&notes));
            assert!(turn_on_question(Some(&warning)).ends_with(&format!("\n\n{warning}")));
        }
        assert!(!turn_on_question(None).contains("On this system"));
    }

    #[test]
    fn the_warning_names_each_note_of_the_catalog() {
        assert_eq!(other_system_warning(&[]), OTHER_SYSTEM_GENERAL);
        assert_eq!(
            other_system_warning(&["  ".to_owned()]),
            OTHER_SYSTEM_GENERAL
        );
        assert_eq!(
            other_system_warning(&["each allowed command of a P agent".to_owned()]),
            "On this system, a program that runs as your user can turn on remote access and let \
             in a device of its choice. An agent is such a program when it runs a command with \
             no sandbox: on Full auto, after 'Allow once' or an 'Always allow' rule, and each \
             allowed command of a P agent. The app tells you at each start which phones are \
             paired."
        );
        assert!(
            other_system_warning(&["the P case".to_owned(), "the Q case".to_owned()])
                .contains("an 'Always allow' rule, the P case, and the Q case. The app")
        );
    }

    #[test]
    fn the_start_notice_names_the_count_and_the_newest_phone() {
        assert_eq!(
            start_notice(2, Some(("Pixel", "2026-12-30"))),
            "Remote access is on. Paired phones: 2. The newest: Pixel, paired on 2026-12-30."
        );
        assert_eq!(
            start_notice(0, None),
            "Remote access is on. Paired phones: 0."
        );
    }
}
