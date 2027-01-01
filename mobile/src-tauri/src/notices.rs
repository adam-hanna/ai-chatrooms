//! The notices of the phone (`docs/design-phone.md`, section 17).
//!
//! The computer decides about a notice with the rules of the desktop and
//! sends the frame `Notice`. The phone Rust writes the text and shows it as a
//! local notification; the webview has no notification permission.
//!
//! The rules of the phone:
//!
//! - **On the lock screen** the text has no room name and no agent name by
//!   default ("An approval waits"), because other people can see a locked
//!   phone. The switch "Show room and agent names" (`showNames`) is off by
//!   default. The same rule holds for the name of the computer and of a
//!   phone in `new_phone` and `not_saved`.
//! - The phone has its own switch for each kind of section 17, with the
//!   defaults of the desktop. It can only narrow what the computer allows.
//!   `new_phone` (a new phone connected to the computer, section 9.7) and
//!   `not_saved` (a change of this phone is in effect but not saved) have no
//!   switch: the user cannot turn them off.
//! - No notice for the room that is open in front.
//! - Each notice also goes to the webview as `phone://notice` while the app
//!   is not locked, so that the UI can show it in the app.

#[cfg(debug_assertions)]
use std::sync::Mutex;

use serde::Serialize;

use crate::settings::PhoneSettings;

/// The title of each notification.
pub const TITLE: &str = "AI Chatrooms";

/// The kind of a new phone (section 9.7).
pub const NEW_PHONE: &str = "new_phone";
/// The kind of a change of this phone that is in effect but not saved.
pub const NOT_SAVED: &str = "not_saved";

/// The sentence of the limit (section 17), for the screen "This phone".
pub const LIMIT: &str = "You get notifications only while the app runs. iPhone stops the app a short time after you leave it. Android can stop it too.";

/// One notice of the computer, as the frame gives it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Notice {
    pub kind: String,
    /// The ID of the room, or `None` for a notice of the computer (issue
    /// #599).
    pub room_id: Option<String>,
    pub room_name: String,
    pub member_name: Option<String>,
    pub count: u32,
}

/// A name in a text: no control or format character, and at most 40
/// characters, as on the desktop.
fn shown(name: &str) -> String {
    aichatrooms_remote::pairing::clean_name(name).unwrap_or_else(|| "?".to_owned())
}

/// The text of a notice. With `names` off, the text has no room, agent,
/// computer or phone name.
pub fn text(notice: &Notice, names: bool) -> String {
    let count = notice.count.max(1);
    let one = count == 1;
    let room = shown(&notice.room_name);
    let member = notice.member_name.as_deref().map(shown);
    match (notice.kind.as_str(), names) {
        ("approval", false) if one => "An approval waits".to_owned(),
        ("approval", false) => format!("{count} approvals wait"),
        ("approval", true) => match member {
            Some(agent) if one => format!("\"{room}\": \"{agent}\" needs approval"),
            _ => format!("\"{room}\": {count} approvals wait"),
        },
        ("agent_error", false) if one => "An agent stopped with an error".to_owned(),
        ("agent_error", false) => format!("{count} agents stopped with an error"),
        ("agent_error", true) => match member {
            Some(agent) if one => format!("\"{room}\": \"{agent}\" stopped with an error"),
            _ => format!("\"{room}\": {count} agents stopped with an error"),
        },
        ("guardrail", false) if one => "A message waits for your decision".to_owned(),
        ("guardrail", false) => format!("{count} messages wait for your decision"),
        ("guardrail", true) if one => format!("\"{room}\": a message waits for your decision"),
        ("guardrail", true) => format!("\"{room}\": {count} messages wait for your decision"),
        ("quiet", false) => "A room is quiet".to_owned(),
        ("quiet", true) => format!("\"{room}\" is quiet"),
        ("api_key_route", false) if one => "An agent now uses your API key".to_owned(),
        ("api_key_route", false) => format!("{count} agents now use your API key"),
        ("api_key_route", true) => match member {
            Some(agent) if one => format!("\"{room}\": \"{agent}\" now uses your API key"),
            _ => format!("\"{room}\": {count} agents now use your API key"),
        },
        (NEW_PHONE, false) => {
            "A new phone connected to your computer. If it is not yours, remove it at the computer."
                .to_owned()
        }
        (NEW_PHONE, true) => format!(
            "A new phone \"{}\" connected to \"{room}\". If it is not yours, remove it at the computer.",
            member.unwrap_or_else(|| "?".to_owned())
        ),
        (NOT_SAVED, false) => {
            "Your change is in effect, but the computer did not save it.".to_owned()
        }
        (NOT_SAVED, true) => {
            format!("Your change is in effect, but \"{room}\" did not save it.")
        }
        (_, _) => "Something on your computer needs your attention".to_owned(),
    }
}

/// What the phone does with one notice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decision {
    /// The text of a local notification, if one shows.
    pub notification: Option<String>,
}

/// The room that the UI shows, when the app is in front and not locked.
#[derive(Clone, Copy, Debug, Default)]
pub struct OpenRoom<'a> {
    pub id: Option<&'a str>,
    pub name: Option<&'a str>,
}

impl OpenRoom<'_> {
    /// `true` when `notice` is of this room. Issue #599: by the room ID,
    /// because two rooms can have one name. Only a frame with no room ID
    /// (an earlier computer) falls back to the name.
    fn shows(&self, notice: &Notice) -> bool {
        match notice.room_id.as_deref() {
            Some(room) => self.id == Some(room),
            None => self.name == Some(notice.room_name.as_str()),
        }
    }
}

/// The rules of section 17.
pub fn decide(notice: &Notice, settings: &PhoneSettings, open_room: OpenRoom<'_>) -> Decision {
    let fixed = matches!(notice.kind.as_str(), NEW_PHONE | NOT_SAVED);
    if !fixed && !settings.notices.allows(&notice.kind) {
        return Decision { notification: None };
    }
    if !fixed && open_room.shows(notice) {
        return Decision { notification: None };
    }
    Decision {
        notification: Some(text(notice, settings.show_names)),
    }
}

/// The local notifications of the OS. Each method can block on the plugin:
/// the phone calls them in a blocking task, never in the event pump.
pub trait Notifier: Send + Sync {
    /// Shows one notification when the OS allows it. It never asks for the
    /// permission and never waits for the user.
    fn show(&self, title: &str, body: &str);
    /// Asks the OS for the permission to show notifications, when it was not
    /// asked yet. It can wait for the user. The phone calls it at a moment
    /// when the user is in the app: after an unlock or a pairing.
    fn ask_permission(&self);
    /// Removes each notification of the app that the OS shows now (after
    /// "Start again on this phone": they can hold names of before).
    fn remove_all(&self);
}

/// A run on a computer, for development: no notification centre, only a
/// log line with no text.
#[derive(Debug, Default)]
pub struct LogNotifier;

impl Notifier for LogNotifier {
    fn show(&self, _title: &str, _body: &str) {
        tracing::info!("phone: a notice (a run on a computer shows no notification)");
    }

    fn ask_permission(&self) {}

    fn remove_all(&self) {}
}

/// The notification plugin of a phone.
#[cfg(mobile)]
pub struct MobileNotifier(pub tauri::AppHandle);

#[cfg(mobile)]
impl Notifier for MobileNotifier {
    fn show(&self, title: &str, body: &str) {
        use tauri::plugin::PermissionState;
        use tauri_plugin_notification::NotificationExt;
        let notification = self.0.notification();
        // Only a read of the state: the question to the user is
        // `ask_permission`, at a moment when the user is in the app.
        if notification.permission_state().ok() != Some(PermissionState::Granted) {
            return;
        }
        if notification
            .builder()
            .title(title)
            .body(body)
            .show()
            .is_err()
        {
            tracing::warn!("phone: a notification did not show");
        }
    }

    fn ask_permission(&self) {
        use tauri::plugin::PermissionState;
        use tauri_plugin_notification::NotificationExt;
        let notification = self.0.notification();
        if matches!(
            notification.permission_state(),
            Ok(PermissionState::Prompt | PermissionState::PromptWithRationale)
        ) && notification.request_permission().is_err()
        {
            tracing::info!("phone: the question about notifications did not show");
        }
    }

    fn remove_all(&self) {
        use tauri_plugin_notification::NotificationExt;
        if self.0.notification().remove_all_active().is_err() {
            tracing::warn!("phone: the notifications of before were not removed");
        }
    }
}

/// The name under which [`RecordingNotifier`] keeps a
/// [`Notifier::remove_all`] in the list of events of its journal.
#[cfg(debug_assertions)]
pub const REMOVE_ALL_STEP: &str = "test://notifications-removed";

/// Notifications for tests: it keeps each one. Only in a debug build, so no
/// release build holds it.
#[cfg(debug_assertions)]
#[derive(Debug, Default)]
pub struct RecordingNotifier {
    shown: Mutex<Vec<String>>,
    asked: std::sync::atomic::AtomicUsize,
    /// While it holds a receiver, each `show` waits for one message on it:
    /// a notification centre that does not answer.
    hold: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    removed: std::sync::atomic::AtomicUsize,
    /// A webview of a test that also keeps each [`Notifier::remove_all`], so
    /// that the test sees the order of the steps.
    journal: Option<std::sync::Arc<crate::ui::RecordingUi>>,
}

#[cfg(debug_assertions)]
impl RecordingNotifier {
    /// Notifications that also write each removal to `journal`.
    pub fn with_journal(journal: std::sync::Arc<crate::ui::RecordingUi>) -> Self {
        Self {
            journal: Some(journal),
            ..Self::default()
        }
    }

    /// How many times the phone removed the notifications.
    pub fn removed(&self) -> usize {
        self.removed.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The body of each notification so far.
    pub fn shown(&self) -> Vec<String> {
        self.shown
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// How many times the phone asked for the permission.
    pub fn asked(&self) -> usize {
        self.asked.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// From now on each `show` waits until the sender sends one message (or
    /// is dropped). Gives the sender.
    pub fn hold(&self) -> std::sync::mpsc::Sender<()> {
        let (release, wait) = std::sync::mpsc::channel();
        *self
            .hold
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(wait);
        release
    }
}

#[cfg(debug_assertions)]
impl Notifier for RecordingNotifier {
    fn show(&self, _title: &str, body: &str) {
        {
            let hold = self
                .hold
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(wait) = hold.as_ref() {
                let _ = wait.recv();
            }
        }
        self.shown
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(body.to_owned());
    }

    fn ask_permission(&self) {
        self.asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }

    fn remove_all(&self) {
        self.removed
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if let Some(journal) = &self.journal {
            journal.note(REMOVE_ALL_STEP);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::NoticeSwitches;

    fn notice(kind: &str, count: u32) -> Notice {
        Notice {
            kind: kind.to_owned(),
            room_id: Some("room-1".to_owned()),
            room_name: "Secret room".to_owned(),
            member_name: Some("Secret agent".to_owned()),
            count,
        }
    }

    const KINDS: [&str; 8] = [
        "approval",
        "agent_error",
        "guardrail",
        "quiet",
        "api_key_route",
        NEW_PHONE,
        NOT_SAVED,
        "a_kind_of_a_later_version",
    ];

    #[test]
    fn by_default_no_text_has_a_name() {
        let settings = PhoneSettings::default();
        for kind in KINDS {
            for count in [1, 3] {
                let decision = decide(&notice(kind, count), &settings, OpenRoom::default());
                let text = decision.notification.expect("a notification");
                assert!(!text.contains("Secret"), "{kind}: {text}");
                assert!(!text.is_empty());
            }
        }
    }

    #[test]
    fn with_the_switch_on_the_text_has_the_names_of_the_desktop() {
        let settings = PhoneSettings {
            show_names: true,
            ..PhoneSettings::default()
        };
        let text = decide(&notice("approval", 1), &settings, OpenRoom::default()).notification;
        assert_eq!(
            text.as_deref(),
            Some("\"Secret room\": \"Secret agent\" needs approval")
        );
        let text = decide(&notice("approval", 2), &settings, OpenRoom::default()).notification;
        assert_eq!(text.as_deref(), Some("\"Secret room\": 2 approvals wait"));
        let text = decide(&notice(NEW_PHONE, 1), &settings, OpenRoom::default()).notification;
        assert!(
            text.unwrap()
                .contains("\"Secret agent\" connected to \"Secret room\"")
        );
    }

    #[test]
    fn a_name_cannot_carry_control_or_direction_characters() {
        let settings = PhoneSettings {
            show_names: true,
            ..PhoneSettings::default()
        };
        let mut odd = notice("quiet", 1);
        odd.room_name = "a\u{202e}b\nc".to_owned();
        assert_eq!(
            decide(&odd, &settings, OpenRoom::default())
                .notification
                .as_deref(),
            Some("\"abc\" is quiet")
        );
    }

    #[test]
    fn the_switches_narrow_but_not_for_new_phone_and_not_saved() {
        let settings = PhoneSettings {
            notices: NoticeSwitches {
                approval: false,
                agent_error: false,
                guardrail: false,
                quiet: false,
                api_key_route: false,
            },
            ..PhoneSettings::default()
        };
        for kind in [
            "approval",
            "agent_error",
            "guardrail",
            "quiet",
            "api_key_route",
        ] {
            assert_eq!(
                decide(&notice(kind, 1), &settings, OpenRoom::default()).notification,
                None,
                "{kind}"
            );
        }
        assert!(
            decide(&notice(NEW_PHONE, 1), &settings, OpenRoom::default())
                .notification
                .is_some()
        );
        assert!(
            decide(&notice(NOT_SAVED, 1), &settings, OpenRoom::default())
                .notification
                .is_some()
        );
    }

    fn open<'a>(id: &'a str, name: &'a str) -> OpenRoom<'a> {
        OpenRoom {
            id: Some(id),
            name: Some(name),
        }
    }

    #[test]
    fn no_notice_for_the_room_that_is_open_in_front() {
        let settings = PhoneSettings::default();
        assert_eq!(
            decide(
                &notice("approval", 1),
                &settings,
                open("room-1", "Secret room")
            )
            .notification,
            None
        );
        assert!(
            decide(
                &notice("approval", 1),
                &settings,
                open("room-2", "Other room")
            )
            .notification
            .is_some()
        );
        // Issue #599: another room with the same name is another room.
        assert!(
            decide(
                &notice("approval", 1),
                &settings,
                open("room-2", "Secret room")
            )
            .notification
            .is_some()
        );
        // A frame with no room ID (an earlier computer): the name decides.
        let mut old = notice("approval", 1);
        old.room_id = None;
        assert_eq!(
            decide(&old, &settings, open("room-2", "Secret room")).notification,
            None
        );
        // The name of the computer can be the name of a room: a new phone
        // always shows.
        assert!(
            decide(
                &notice(NEW_PHONE, 1),
                &settings,
                open("room-1", "Secret room")
            )
            .notification
            .is_some()
        );
    }
}
