//! The types of remote access that the UI sees (`docs/design-phone.md`,
//! sections 4.3, 7.3 and 9.1), with TypeScript bindings in `src/bindings/`.
//!
//! [`RemoteAccessView`] goes only to the window of the computer: it holds the
//! live pairing text. [`LinkState`] is the state of the phone toward one
//! computer. [`Reason`] is the one closed list of why something does not
//! work, on both sides; the UI has one sentence for each kind. The sentence
//! of the design is in the comment of each kind. [`SurfaceView`] is the
//! surface as a list for the UI (section 4.3).
//!
//! A time is milliseconds since the Unix epoch, as `UnixMillis` of the core.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::surface::{COMMANDS, Confirm, Effect};
use crate::wire::PROTOCOL;

/// The side that must update when the versions do not fit (section 7.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum UpdateSide {
    /// "Update the phone app".
    Phone,
    /// "Update AI Chatrooms on the computer".
    Computer,
}

/// The settings group "Remote access" of the computer (section 9.1).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct RemoteAccessView {
    pub state: RemoteState,
    /// `true` when `stayAwake`, `ownRelay` and `phones` are the stored
    /// values: the core checked the settings file in this run, or no file
    /// exists (then the core keeps a change in memory and writes it at the
    /// first "Turn on"). `false` before the check of a file: the core gives
    /// default values, and the page shows none of them (issue #599).
    /// `startAtLogin` is the answer of the OS, also before the check (issue
    /// #624).
    pub checked: bool,
    /// The warning of section 19.3 for this system, the same text as in the
    /// question "Turn on remote access?": `None` on macOS. The core builds it
    /// from the catalog, so the page has no provider name (issue #598).
    pub system_warning: Option<String>,
    /// What the OS says about the login item of the app, not what the app
    /// wrote (section 13.2; issue #624): on macOS and Linux, that the file
    /// of the entry exists (issue #631). The core reads the OS at each read
    /// of this view by the page and after each change. When the OS did not
    /// answer ([`RemoteAccessView::start_at_login_unknown`]), and before the
    /// first read, it is the last value that the app knows.
    pub start_at_login: bool,
    /// `true` when the last read of the login item got no answer from the
    /// OS. The page then says so, and the switch still works.
    pub start_at_login_unknown: bool,
    pub stay_awake: StayAwake,
    /// One `https` URL, or `None` for the public relays (section 18).
    pub own_relay: Option<String>,
    pub phones: Vec<PairedPhone>,
    /// The live pairing, while one is alive. Only one is alive.
    pub pairing: Option<LivePairing>,
}

/// One change of the settings group "Remote access" of the computer: the
/// argument of the command `set_remote_access` (`docs/design-phone.md`,
/// sections 5.4 and 9.1; phone issue 0.2). One change for each call, so
/// that a save of one switch never writes an old value of another one.
/// Only the window of the computer sends it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum RemoteAccessChange {
    /// Turn remote access on. The first time, the core makes the keys
    /// (section 9.4).
    TurnOn,
    /// Turn remote access off: no endpoint, no socket, no lookup, no relay
    /// (section 10).
    TurnOff,
    /// The switch "Start at login" (section 13.2).
    StartAtLogin { on: bool },
    /// The setting "Keep the computer awake" (section 13.3).
    StayAwake { value: StayAwake },
    /// The own relay: one `https` URL, or `None` for the public relays
    /// (section 18).
    OwnRelay { url: Option<String> },
    /// "Reset remote access": a new file and a new key; each phone must
    /// pair again (section 9.2). The core asks first, in a panel of the OS.
    Reset,
}

/// The state of remote access on the computer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum RemoteState {
    /// No endpoint, no socket, no lookup, no relay (section 10).
    Off,
    /// The key is read and the endpoint starts. The page says: "Your
    /// computer can ask for your permission to use the key."
    Starting,
    On,
    Failed {
        reason: Reason,
    },
}

/// The setting "Keep the computer awake" (section 13.3). It has an effect
/// only while remote access is on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum StayAwake {
    Never,
    /// At least one member is in a turn, with 2 minutes after the last one.
    #[default]
    WhileAgentsWork,
    WhileRemoteAccessIsOn,
}

/// A phone in the list of the computer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct PairedPhone {
    /// The first 8 hex characters of the key of the phone
    /// (`pairing::short_key`). `RemovePhone` names a phone by it.
    pub key: String,
    /// The name that the phone gave at the pairing, after the clean-up.
    pub name: String,
    pub paired_at: i64,
    pub last_seen: Option<i64>,
    pub connected: bool,
    /// `false` until the first connection of the phone after its pairing
    /// (section 8.3).
    pub confirmed: bool,
}

/// The live pairing code (section 8.1). `Debug` does not show the text.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct LivePairing {
    /// The pairing text of the QR code: a secret for 5 minutes. The page
    /// shows it as a QR code, and as text only after "Show as text". Never
    /// on the clipboard.
    pub text: String,
    pub ends_at: i64,
    pub step: PairingStep,
}

impl fmt::Debug for LivePairing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LivePairing")
            .field("ends_at", &self.ends_at)
            .field("step", &self.step)
            .finish_non_exhaustive()
    }
}

/// The step of the live pairing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum PairingStep {
    /// The page shows the code and waits for a phone.
    ShowCode,
    /// A phone sent the right secret. The panel of the OS asks the user
    /// with the name and the six digits.
    Asking { phone_name: String, digits: String },
    /// The user chose "Allow".
    Paired { phone_name: String },
    /// The code ended with no pairing.
    Ended { reason: Reason },
}

/// The state of the phone toward one computer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum LinkState {
    /// The screen "Connecting", with "Choose another computer".
    Connecting,
    /// `relayed`: the path goes through a relay, not direct.
    Connected { relayed: bool },
    /// No connection. The phone tries again at `next_try_at`, or at once
    /// after a change of the network.
    Retrying { reason: Reason, next_try_at: i64 },
    /// The phone tries again only when the user asks, or when the app comes
    /// to the front (section 7.3).
    Stopped { reason: Reason },
}

/// Why something does not work, on the phone or on the computer. A closed
/// list: the UI has one sentence for each kind. A new kind is a change of
/// the snapshot (section 7.5).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum Reason {
    // The close codes of section 7.3.
    /// "This computer removed this phone. Pair it again."
    NotPaired,
    /// "Update the phone app" or "Update AI Chatrooms on the computer".
    Version { side: UpdateSide },
    /// "Remote access is off on the computer."
    RemoteOff,
    /// A newer connection of the same phone is open.
    Replaced,
    /// "The app on the computer closed." With `update`: "The app on the
    /// computer restarts for an update."
    Stopping { update: bool },
    /// A frame of the other side was wrong. The log has a line.
    BadFrame,

    // The phone, with no close code.
    /// "The computer does not answer. If it removed this phone, pair it
    /// again."
    Unreachable,
    /// After 2 minutes with no answer, after an update, on a macOS computer
    /// with the ad hoc signature: "The computer does not answer. After an
    /// update, macOS can wait for a person to type the password at the
    /// computer." (section 9.5)
    WaitsForPassword,
    /// The OS of the phone says that it has no network.
    Offline,

    // A pairing (section 8.1).
    /// "Another device used this code. Choose 'Do not allow' at the
    /// computer."
    CodeUsed,
    /// The secret was wrong. The code is ended.
    WrongCode,
    /// The code ended (5 minutes, "Cancel", or the page closed), or no code
    /// is alive.
    NoCode,
    /// The user chose "Do not allow".
    Declined,
    /// The computer has 8 phones (section 8.3).
    TooManyPhones,
    /// The computer refused the device key of the phone: it is the pairing
    /// key or the key of the computer (section 8.5). "Pair again."
    BadDeviceKey,

    // The computer (sections 9.2, 9.4 and 18).
    /// "The settings of remote access changed outside the app."
    SettingsChanged,
    /// The user refused the access to the key store. Final until "Try
    /// again".
    KeyStoreRefused,
    /// The key store is locked.
    KeyStoreLocked,
    /// The key store did not answer after 5 tries.
    KeyStoreFailed,
    /// This system has no key store (Linux with no Secret Service). Remote
    /// access cannot turn on.
    NoKeyStore,
    /// An entry of the key store cannot be read. The app does not replace it:
    /// "Reset remote access" makes new keys, and each phone pairs again.
    KeyUnreadable,
    /// No relay answers. Phones on the same network can still connect
    /// directly.
    NoRelay,
    /// The endpoint did not start.
    EndpointFailed,
}

/// When the phone asks for the proof of the user, as the UI sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum ConfirmKind {
    Never,
    Always,
    /// It depends on the arguments. The phone Rust decides.
    When,
}

/// One command of the surface, as the UI sees it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct CommandAccess {
    pub name: String,
    /// A phone can call it. The phone UI hides a button of a command with
    /// `false`.
    pub phone: bool,
    pub change: bool,
    pub confirm: ConfirmKind,
}

/// The surface as a list for the UI (section 4.3), from
/// [`crate::surface::COMMANDS`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct SurfaceView {
    pub protocol: u32,
    pub commands: Vec<CommandAccess>,
}

/// The surface of this build as a list for the UI.
pub fn surface_view() -> SurfaceView {
    SurfaceView {
        protocol: PROTOCOL,
        commands: COMMANDS
            .iter()
            .map(|rule| CommandAccess {
                name: rule.name.to_owned(),
                phone: rule.phone(),
                change: rule.effect == Effect::Change,
                confirm: match rule.confirm {
                    Confirm::Never => ConfirmKind::Never,
                    Confirm::Always => ConfirmKind::Always,
                    Confirm::When(_) => ConfirmKind::When,
                },
            })
            .collect(),
    }
}

/// The name of the data file of [`surface_view`] in `src/bindings/`.
pub const SURFACE_FILE: &str = "RemoteSurface.json";

/// [`surface_view`] as the text of [`SURFACE_FILE`]: one command on each
/// line, in the order of `COMMANDS`, so that git can merge two branches that
/// each add a command (`AGENTS.md`, "Parallel work"). The UI of the phone
/// (issue 0.3, `src/core/platform.ts`) imports this file; `pnpm bindings`
/// writes it, and CI fails when it differs from the commit.
pub fn surface_view_json() -> String {
    let view = surface_view();
    let lines: Vec<String> = view
        .commands
        .iter()
        .map(|command| {
            format!(
                "    {}",
                serde_json::to_string(command).unwrap_or_else(|_| "null".to_owned())
            )
        })
        .collect();
    format!(
        "{{\n  \"protocol\": {},\n  \"commands\": [\n{}\n  ]\n}}\n",
        view.protocol,
        lines.join(",\n")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Writes [`SURFACE_FILE`] next to the TypeScript bindings. `pnpm
    /// bindings` runs each test named `export_bindings*` with
    /// `TS_RS_EXPORT_DIR`; a plain `cargo test` writes into the ignored
    /// folder `bindings/` of the crate, as ts-rs does.
    #[test]
    fn export_bindings_remote_surface_json() {
        let dir = std::env::var_os("TS_RS_EXPORT_DIR").map_or_else(
            || std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("bindings"),
            std::path::PathBuf::from,
        );
        std::fs::create_dir_all(&dir).unwrap();
        let text = surface_view_json();
        let parsed: SurfaceView = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed, surface_view());
        std::fs::write(dir.join(SURFACE_FILE), text).unwrap();
    }

    #[test]
    fn the_view_types_have_the_json_shape_of_the_bindings() {
        let view = RemoteAccessView {
            state: RemoteState::Failed {
                reason: Reason::Version {
                    side: UpdateSide::Computer,
                },
            },
            checked: true,
            system_warning: Some("On this system".into()),
            start_at_login: false,
            start_at_login_unknown: true,
            stay_awake: StayAwake::default(),
            own_relay: None,
            phones: vec![PairedPhone {
                key: "0011aabb".into(),
                name: "Pixel".into(),
                paired_at: 1,
                last_seen: None,
                connected: false,
                confirmed: true,
            }],
            pairing: Some(LivePairing {
                text: "aichatrooms-pair:1?secret".into(),
                ends_at: 2,
                step: PairingStep::Asking {
                    phone_name: "Pixel".into(),
                    digits: "012345".into(),
                },
            }),
        };
        assert_eq!(
            serde_json::to_value(&view).unwrap(),
            json!({
                "state": { "kind": "failed", "reason": { "kind": "version", "side": "computer" } },
                "checked": true,
                "systemWarning": "On this system",
                "startAtLogin": false,
                "startAtLoginUnknown": true,
                "stayAwake": "while_agents_work",
                "ownRelay": null,
                "phones": [{ "key": "0011aabb", "name": "Pixel", "pairedAt": 1, "lastSeen": null,
                             "connected": false, "confirmed": true }],
                "pairing": { "text": "aichatrooms-pair:1?secret", "endsAt": 2,
                             "step": { "kind": "asking", "phoneName": "Pixel", "digits": "012345" } },
            })
        );
        assert!(!format!("{view:?}").contains("secret"), "{view:?}");
        assert_eq!(
            serde_json::to_value(LinkState::Retrying {
                reason: Reason::Stopping { update: true },
                next_try_at: 5
            })
            .unwrap(),
            json!({ "kind": "retrying", "reason": { "kind": "stopping", "update": true }, "nextTryAt": 5 })
        );
    }

    #[test]
    fn the_surface_view_has_each_command() {
        let view = surface_view();
        assert_eq!(view.protocol, PROTOCOL);
        assert_eq!(view.commands.len(), COMMANDS.len());
        let export = view
            .commands
            .iter()
            .find(|c| c.name == "export_room")
            .unwrap();
        assert!(!export.phone);
        let delete = view
            .commands
            .iter()
            .find(|c| c.name == "delete_room")
            .unwrap();
        assert!(delete.phone && delete.change && delete.confirm == ConfirmKind::Always);
    }
}
