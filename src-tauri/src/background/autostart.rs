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
    use std::sync::{Arc, Mutex};

    use aichatrooms_remote::view::Reason;

    use super::*;

    /// A login item in memory: no test writes a login entry of the machine.
    #[derive(Clone, Default)]
    pub(crate) struct FakeLoginItem {
        pub(crate) enabled: Arc<Mutex<bool>>,
        pub(crate) calls: Arc<Mutex<Vec<&'static str>>>,
        pub(crate) fail: bool,
    }

    impl LoginItem for FakeLoginItem {
        fn is_enabled(&self) -> Result<bool, String> {
            self.calls.lock().unwrap().push("is_enabled");
            Ok(*self.enabled.lock().unwrap())
        }

        fn enable(&self) -> Result<(), String> {
            self.calls.lock().unwrap().push("enable");
            if self.fail {
                return Err("refused".to_owned());
            }
            *self.enabled.lock().unwrap() = true;
            Ok(())
        }

        fn disable(&self) -> Result<(), String> {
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
}
