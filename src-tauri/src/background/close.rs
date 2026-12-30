//! The close of the window and the start with no window
//! (`docs/design-phone.md`, sections 13.1 and 13.2).
//!
//! Pure rules only. `background/mod.rs` gives them the facts and does what
//! they say through [`super::WindowOs`].
//!
//! **The table of section 13.1.** [`close_action`] is the one rule for a
//! close request of the main window:
//!
//! | Remote access | Close of the window |
//! | --- | --- |
//! | Off (also `failed`) | Ends the app, as today |
//! | On (also `starting`) | The window goes away; the core, the agents and the phones go on |
//!
//! A quit ends the app in each row (`lib.rs`, `ends_core`).
//!
//! **Away: hide or minimize.** The window hides only where the tray is a
//! sure way back. Where it is not, the window only minimizes
//! ([`away_mode`]): when the tray could not be made (section 13.1), and on
//! Linux in each case, because some desktops show no tray and the app
//! cannot see if the desktop shows its icon. A minimized window stays in
//! the task bar, so the user always has a sign of the app.
//!
//! **The start with `--hidden`.** The login item of section 13.2 starts the
//! app with [`HIDDEN_ARG`]. The argument does nothing else: the window stays
//! away only while the core starts and while remote access is on or starts.
//! [`hidden_start_step`] shows it when the core fails, when remote access
//! is off or failed (the key store refuses, the endpoint fails, the mark
//! "off"), and when the start takes longer than [`START_LIMIT`].

use std::ffi::OsStr;
use std::time::Duration;

/// The argument of a start at login (section 13.2).
pub const HIDDEN_ARG: &str = "--hidden";

/// The longest time that a start with [`HIDDEN_ARG`] keeps the window away
/// before remote access is known. Then the window shows: an app with no
/// window and no tray must not stay.
pub const START_LIMIT: Duration = Duration::from_secs(60);

/// The file in the data directory that says that the panel of the first
/// close was shown (section 13.1). It holds no data.
pub const CLOSE_TOLD_FILE: &str = "remote-close-told";

/// `true` when the arguments of the process ask for a start with no window.
/// The first item is the program and is not read. Only the exact argument
/// counts.
pub fn hidden_start<I, S>(args: I) -> bool
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    args.into_iter()
        .skip(1)
        .any(|arg| arg.as_ref() == OsStr::new(HIDDEN_ARG))
}

/// How the app puts the window away.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Away {
    /// The window hides. The tray or the icon in the Dock brings it back.
    Hide,
    /// The window minimizes. It stays in the task bar.
    Minimize,
}

/// The way the window goes away on `os` (`std::env::consts::OS`).
pub fn away_mode(os: &str, tray_failed: bool) -> Away {
    if tray_failed || os == "linux" {
        Away::Minimize
    } else {
        Away::Hide
    }
}

/// What a close request of the main window does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseStep {
    /// The window closes, and the app ends, as today.
    Close,
    /// The window goes away. The app runs on.
    Away(Away),
}

/// The table of section 13.1. `remote_on` is `true` while remote access is
/// on or starts.
pub fn close_action(remote_on: bool, away: Away) -> CloseStep {
    if remote_on {
        CloseStep::Away(away)
    } else {
        CloseStep::Close
    }
}

/// What a start with [`HIDDEN_ARG`] sees.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartSeen {
    /// The core still starts.
    CoreStarting,
    /// The core did not start.
    CoreFailed,
    /// The core is ready, and remote access is not attached yet.
    NoService,
    /// Remote access is known. `on` is `true` while it is on or starts.
    Remote { on: bool },
}

/// The next step of a start with [`HIDDEN_ARG`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartStep {
    /// Keep the window away, and look again later.
    Wait,
    /// Remote access is on: the start is done, and the window stays away.
    Keep,
    /// Show the window. The start is done.
    Show,
}

/// The rule of a start with [`HIDDEN_ARG`], `waited` after the start.
pub fn hidden_start_step(seen: StartSeen, waited: Duration) -> StartStep {
    match seen {
        StartSeen::CoreFailed | StartSeen::Remote { on: false } => StartStep::Show,
        StartSeen::Remote { on: true } => StartStep::Keep,
        StartSeen::CoreStarting | StartSeen::NoService if waited >= START_LIMIT => StartStep::Show,
        StartSeen::CoreStarting | StartSeen::NoService => StartStep::Wait,
    }
}

/// Section 13.1: "When it turns off with a hidden window, the window opens
/// again." `true` when the window is away by the app and remote access is
/// no longer on (off, failed, or stopped).
pub fn shows_again(away_by_app: bool, remote_on: bool) -> bool {
    away_by_app && !remote_on
}

/// The text of the panel of the first close (section 13.1) on `os`. It says
/// that the app runs on, and names the way to quit.
pub fn first_close_text(product: &str, os: &str) -> String {
    let way = match os {
        "macos" => format!(
            "To quit, choose Quit in the {product} icon in the menu bar, or press Command-Q."
        ),
        "windows" => {
            format!("To quit, choose Quit in the {product} icon in the notification area.")
        }
        _ => format!(
            "The window is minimized. To quit, choose Quit in the {product} icon of the tray. \
             When your desktop shows no tray, turn off remote access, then close the window."
        ),
    };
    format!("{product} runs on while remote access is on, so that your phones can reach it. {way}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_argument_hides_only_as_an_exact_argument_after_the_program() {
        assert!(hidden_start(["/app/ai-chatrooms", "--hidden"]));
        assert!(hidden_start(["app", "--other", "--hidden"]));
        assert!(!hidden_start(["app"]));
        assert!(!hidden_start(Vec::<String>::new()));
        // The program itself is not an argument.
        assert!(!hidden_start(["--hidden"]));
        assert!(!hidden_start(["app", "--hidden=yes"]));
        assert!(!hidden_start(["app", "--HIDDEN"]));
        assert!(!hidden_start(["app", "-hidden"]));
    }

    /// Row "Off" of the table of section 13.1: a close ends the app as today,
    /// in each way the window can go away.
    #[test]
    fn row_off_a_close_ends_the_app() {
        for away in [Away::Hide, Away::Minimize] {
            assert_eq!(close_action(false, away), CloseStep::Close);
        }
    }

    /// Row "On" of the table of section 13.1: a close puts the window away.
    #[test]
    fn row_on_a_close_puts_the_window_away() {
        assert_eq!(close_action(true, Away::Hide), CloseStep::Away(Away::Hide));
        assert_eq!(
            close_action(true, Away::Minimize),
            CloseStep::Away(Away::Minimize)
        );
    }

    /// Section 13.1: with no tray a close only minimizes. Linux always
    /// minimizes, because the app cannot see if the desktop shows a tray.
    #[test]
    fn the_window_hides_only_with_a_tray_and_not_on_linux() {
        assert_eq!(away_mode("macos", false), Away::Hide);
        assert_eq!(away_mode("windows", false), Away::Hide);
        assert_eq!(away_mode("macos", true), Away::Minimize);
        assert_eq!(away_mode("windows", true), Away::Minimize);
        assert_eq!(away_mode("linux", false), Away::Minimize);
        assert_eq!(away_mode("linux", true), Away::Minimize);
    }

    #[test]
    fn a_hidden_start_keeps_the_window_away_only_while_remote_access_is_on() {
        let early = Duration::from_secs(1);
        assert_eq!(
            hidden_start_step(StartSeen::CoreStarting, early),
            StartStep::Wait
        );
        assert_eq!(
            hidden_start_step(StartSeen::NoService, early),
            StartStep::Wait
        );
        assert_eq!(
            hidden_start_step(StartSeen::Remote { on: true }, early),
            StartStep::Keep
        );
        // Remote access off, failed, or kept off by the mark: the window shows.
        assert_eq!(
            hidden_start_step(StartSeen::Remote { on: false }, early),
            StartStep::Show
        );
        // The core did not start.
        assert_eq!(
            hidden_start_step(StartSeen::CoreFailed, early),
            StartStep::Show
        );
    }

    /// Section 13.2: the limit is one minute, as the design says.
    #[test]
    fn the_limit_of_a_hidden_start_is_one_minute() {
        assert_eq!(START_LIMIT, Duration::from_secs(60));
        let seen = StartSeen::NoService;
        assert_eq!(
            hidden_start_step(seen, Duration::from_secs(59)),
            StartStep::Wait
        );
        assert_eq!(
            hidden_start_step(seen, Duration::from_secs(60)),
            StartStep::Show
        );
    }

    #[test]
    fn a_hidden_start_shows_the_window_after_its_limit() {
        for seen in [StartSeen::CoreStarting, StartSeen::NoService] {
            assert_eq!(hidden_start_step(seen, START_LIMIT), StartStep::Show);
            assert_eq!(
                hidden_start_step(seen, START_LIMIT - Duration::from_millis(1)),
                StartStep::Wait
            );
        }
        // A known state does not wait for the limit.
        assert_eq!(
            hidden_start_step(StartSeen::Remote { on: true }, START_LIMIT * 2),
            StartStep::Keep
        );
    }

    #[test]
    fn the_window_opens_again_when_remote_access_ends() {
        assert!(shows_again(true, false));
        assert!(!shows_again(true, true));
        assert!(!shows_again(false, false));
        assert!(!shows_again(false, true));
    }

    #[test]
    fn the_first_close_names_the_way_to_quit_on_each_system() {
        let mac = first_close_text("AI Chatrooms", "macos");
        assert!(mac.contains("menu bar") && mac.contains("Command-Q"));
        assert!(first_close_text("AI Chatrooms", "windows").contains("notification area"));
        let linux = first_close_text("AI Chatrooms", "linux");
        assert!(linux.contains("minimized") && linux.contains("turn off remote access"));
        for os in ["macos", "windows", "linux"] {
            assert!(first_close_text("AI Chatrooms", os).starts_with("AI Chatrooms runs on"));
        }
    }
}
