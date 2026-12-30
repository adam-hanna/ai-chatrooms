//! The way from the phone Rust to the webview: events only
//! (`docs/design-phone.md`, sections 4.3 and 6.3).
//!
//! The phone transport of the UI (`src/phone/core/transport.ts`) listens for
//! each event of the computer under its desktop name, with the same payload.
//! So this crate gives each event of the computer to the webview with its
//! name and payload unchanged. The events of the phone itself have the
//! prefix `phone://`.
//!
//! [`Ui`] is a trait, so that a test reads what the webview would get.

#[cfg(debug_assertions)]
use std::sync::Mutex;

use serde_json::Value;

/// `core://resync`: the UI reads each part again (design 6.3). The phone
/// Rust sends one after each `Welcome` and after each unlock.
pub const CORE_RESYNC: &str = "core://resync";
/// The app locked: the UI shows the lock screen and drops what it shows.
pub const PHONE_LOCKED: &str = "phone://locked";
/// The app unlocked. A `core://resync` follows.
pub const PHONE_UNLOCKED: &str = "phone://unlocked";
/// The state of the link to the open computer (`LinkState` of the shared
/// crate), at each change.
pub const PHONE_LINK: &str = "phone://link";
/// The list of computers changed (a pairing, a removal, a new name).
pub const PHONE_COMPUTERS: &str = "phone://computers";
/// A notice of the computer, for the UI of the phone (design 17).
pub const PHONE_NOTICE: &str = "phone://notice";
/// The computer said that the app there restarted: open changes ended with
/// "It is not known if this action was done" (design 6.4).
pub const PHONE_RESTARTED: &str = "phone://restarted";

/// The app goes to the background (`{ "cover": true }`) or comes back
/// (`{ "cover": false }`) while the app lock is on. The UI shows a plain
/// cover over each screen, so that the screenshot of the app switcher holds
/// no content (design 12). The Rust sends it before the app goes away.
pub const PHONE_COVER: &str = "phone://cover";

/// The payload of `core://resync` (`CoreResync` of the desktop core).
pub fn resync_payload() -> Value {
    serde_json::json!({ "lost": 0 })
}

/// The events to the webview.
pub trait Ui: Send + Sync {
    /// Gives the event `name` with `payload` to the webview. It never waits
    /// for the webview.
    fn emit(&self, name: &str, payload: &Value);

    /// Hides the content of the window from the screenshots of the OS (the
    /// app switcher) while `on` (design 12). On Android this is the flag
    /// `FLAG_SECURE` of the window; other systems have no such flag, and the
    /// UI shows the cover of [`PHONE_COVER`]. It never waits.
    fn hide_snapshots(&self, on: bool);

    /// Loads the page of the webview again, so that no state of the page
    /// from before stays (after "Start again on this phone"). It never
    /// waits for the new page.
    fn reload(&self);
}

/// The name under which [`RecordingUi`] keeps a [`Ui::reload`] in its list
/// of events, so that a test sees its order. No real event has this name.
#[cfg(debug_assertions)]
pub const RELOAD_STEP: &str = "test://reload";

/// A webview for tests: it keeps each event. Only in a debug build, so no
/// release build holds it.
#[cfg(debug_assertions)]
#[derive(Debug, Default)]
pub struct RecordingUi {
    events: Mutex<Vec<(String, Value)>>,
    hidden: Mutex<Vec<bool>>,
}

#[cfg(debug_assertions)]
impl RecordingUi {
    /// Each event so far, in order.
    pub fn events(&self) -> Vec<(String, Value)> {
        self.events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// The names of the events so far, in order.
    pub fn names(&self) -> Vec<String> {
        self.events().into_iter().map(|(name, _)| name).collect()
    }

    /// Each call of `hide_snapshots` so far, in order.
    pub fn hidden(&self) -> Vec<bool> {
        self.hidden
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Keeps `step` in the list of events, for a test of the order of the
    /// steps of other fakes.
    pub fn note(&self, step: &str) {
        self.emit(step, &Value::Null);
    }

    /// Forgets the events so far.
    pub fn clear(&self) {
        self.events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }
}

#[cfg(debug_assertions)]
impl Ui for RecordingUi {
    fn emit(&self, name: &str, payload: &Value) {
        self.events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((name.to_owned(), payload.clone()));
    }

    fn hide_snapshots(&self, on: bool) {
        self.hidden
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(on);
    }

    fn reload(&self) {
        self.note(RELOAD_STEP);
    }
}
