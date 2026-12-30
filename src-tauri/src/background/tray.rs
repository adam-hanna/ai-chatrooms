//! The tray icon of remote access and the question before a quit
//! (`docs/design-phone.md`, section 13.1).
//!
//! The tray shows while remote access is on or starts, and while the window
//! is away by the app ([`tray_view`]). Its menu: "Open AI Chatrooms", the
//! count of connected phones, "Turn off remote access", and "Quit".
//!
//! The tray and its menu are core code: Tauri's own tray (the feature
//! `tray-icon`). No plugin, and no permission of the webview. [`TrayOs`] is
//! the thin call to the OS; the tests give a fake, so no test makes a tray
//! icon on the machine.
//!
//! On Linux the tray loads `libayatana-appindicator3` (or
//! `libappindicator3`) at run time, and the library panics when neither
//! loads. So [`TauriTray`] asks `platform::tray_library_loads` first, and a
//! missing library is a tray that could not be made.

use std::sync::{Mutex, PoisonError};

use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{TrayIcon, TrayIconBuilder};
use tauri::{AppHandle, Runtime};

use crate::process::platform;

/// The ID of the tray icon.
pub const TRAY_ID: &str = "remote-access";

/// The IDs of the items of the menu.
pub const OPEN_ID: &str = "open";
pub const PHONES_ID: &str = "phones";
pub const TURN_OFF_ID: &str = "turn-off";
pub const QUIT_ID: &str = "quit";

/// The text of "Turn off".
pub const TURN_OFF_TEXT: &str = "Turn off remote access";

/// The question when the list of the agents that work cannot be read.
pub const QUIT_UNKNOWN_TEXT: &str =
    "The app could not read which agents work now. If you quit, the turns of the agents stop.";

/// What the tray shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayView {
    /// The count of connected phones.
    pub phones: usize,
    /// "Turn off remote access" can do something: remote access is on or
    /// starts.
    pub can_turn_off: bool,
}

/// The rule of the tray: shown while remote access is on or starts, and
/// while the window is away by the app (so that a start with `--hidden`
/// has a sign before remote access is known).
pub fn tray_view(remote_on: bool, away_by_app: bool, phones: usize) -> Option<TrayView> {
    (remote_on || away_by_app).then_some(TrayView {
        phones,
        can_turn_off: remote_on,
    })
}

/// The text of the count of connected phones.
pub fn phones_text(phones: usize) -> String {
    match phones {
        0 => "No phone connected".to_owned(),
        1 => "1 phone connected".to_owned(),
        n => format!("{n} phones connected"),
    }
}

/// The text of "Open".
pub fn open_text(product: &str) -> String {
    format!("Open {product}")
}

/// The text of "Quit".
pub fn quit_text(product: &str) -> String {
    format!("Quit {product}")
}

/// The question before a quit (section 13.1): `None` when no agent works,
/// so the app quits with no question. `Err` means that the list could not
/// be read: the app asks with [`QUIT_UNKNOWN_TEXT`].
pub fn quit_question(rooms_with_work: Result<usize, ()>) -> Option<String> {
    match rooms_with_work {
        Ok(0) => None,
        Ok(1) => Some("Agents work in 1 room. If you quit, their turns stop.".to_owned()),
        Ok(n) => Some(format!(
            "Agents work in {n} rooms. If you quit, their turns stop."
        )),
        Err(()) => Some(QUIT_UNKNOWN_TEXT.to_owned()),
    }
}

/// The tray of the OS.
pub trait TrayOs: Send + Sync {
    /// Shows the tray with `view`, or changes the shown tray to it.
    ///
    /// # Errors
    ///
    /// A text when the tray cannot be made. The app then minimizes the
    /// window in place of a hide (section 13.1).
    fn show(&self, view: &TrayView) -> Result<(), String>;
    /// Removes the tray. It does nothing when no tray shows.
    fn remove(&self);
}

/// The menu items whose text changes.
struct Shown<R: Runtime> {
    _icon: TrayIcon<R>,
    phones: MenuItem<R>,
    turn_off: MenuItem<R>,
}

/// The tray of Tauri. Each call runs on the main thread of the app (Tauri
/// sends it there and waits): call it from a blocking task.
pub struct TauriTray<R: Runtime> {
    app: AppHandle<R>,
    shown: Mutex<Option<Shown<R>>>,
}

impl<R: Runtime> TauriTray<R> {
    pub fn new(app: AppHandle<R>) -> Self {
        Self {
            app,
            shown: Mutex::new(None),
        }
    }

    fn make(&self, view: &TrayView) -> tauri::Result<Shown<R>> {
        let app = &self.app;
        let product = app.package_info().name.clone();
        let open = MenuItem::with_id(app, OPEN_ID, open_text(&product), true, None::<&str>)?;
        let phones = MenuItem::with_id(
            app,
            PHONES_ID,
            phones_text(view.phones),
            false,
            None::<&str>,
        )?;
        let turn_off = MenuItem::with_id(
            app,
            TURN_OFF_ID,
            TURN_OFF_TEXT,
            view.can_turn_off,
            None::<&str>,
        )?;
        let quit = MenuItem::with_id(app, QUIT_ID, quit_text(&product), true, None::<&str>)?;
        let first = PredefinedMenuItem::separator(app)?;
        let second = PredefinedMenuItem::separator(app)?;
        let menu = Menu::with_items(app, &[&open, &first, &phones, &turn_off, &second, &quit])?;
        let mut builder = TrayIconBuilder::with_id(TRAY_ID)
            .tooltip(&product)
            .menu(&menu)
            .on_menu_event(|app, event| super::on_menu(app, event.id().as_ref()));
        if let Some(icon) = app.default_window_icon() {
            builder = builder.icon(icon.clone());
        }
        let icon = builder.build(app)?;
        Ok(Shown {
            _icon: icon,
            phones,
            turn_off,
        })
    }
}

impl<R: Runtime> TrayOs for TauriTray<R> {
    fn show(&self, view: &TrayView) -> Result<(), String> {
        let mut shown = self.shown.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(items) = shown.as_ref() {
            items
                .phones
                .set_text(phones_text(view.phones))
                .and_then(|()| items.turn_off.set_enabled(view.can_turn_off))
                .map_err(|error| error.to_string())?;
            return Ok(());
        }
        if !platform::tray_library_loads() {
            return Err("the library of the tray does not load".to_owned());
        }
        *shown = Some(self.make(view).map_err(|error| error.to_string())?);
        Ok(())
    }

    fn remove(&self) {
        let mut shown = self.shown.lock().unwrap_or_else(PoisonError::into_inner);
        if shown.take().is_some() {
            let _ = self.app.remove_tray_by_id(TRAY_ID);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tray_shows_while_remote_access_is_on_or_the_window_is_away() {
        assert_eq!(
            tray_view(true, false, 2),
            Some(TrayView {
                phones: 2,
                can_turn_off: true
            })
        );
        assert_eq!(
            tray_view(false, true, 0),
            Some(TrayView {
                phones: 0,
                can_turn_off: false
            })
        );
        assert_eq!(tray_view(false, false, 0), None);
    }

    #[test]
    fn the_count_of_phones_reads_well() {
        assert_eq!(phones_text(0), "No phone connected");
        assert_eq!(phones_text(1), "1 phone connected");
        assert_eq!(phones_text(4), "4 phones connected");
        assert_eq!(open_text("AI Chatrooms"), "Open AI Chatrooms");
        assert_eq!(quit_text("AI Chatrooms"), "Quit AI Chatrooms");
    }

    /// Section 13.1: "Quit" while agents work asks first.
    #[test]
    fn a_quit_asks_only_while_agents_work() {
        assert_eq!(quit_question(Ok(0)), None);
        assert_eq!(
            quit_question(Ok(1)).as_deref(),
            Some("Agents work in 1 room. If you quit, their turns stop.")
        );
        assert_eq!(
            quit_question(Ok(2)).as_deref(),
            Some("Agents work in 2 rooms. If you quit, their turns stop.")
        );
        // A list that cannot be read: ask, the safe side.
        assert_eq!(quit_question(Err(())).as_deref(), Some(QUIT_UNKNOWN_TEXT));
    }
}
