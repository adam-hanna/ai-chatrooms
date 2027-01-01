//! The types of the in-app updater at the UI boundary
//! (`docs/design-updater.md`, sections 4.1 and 7.1).
//!
//! They are here and not in `update/`, because the hub answers
//! `HubCommand::SetUpdateHold` with [`WorkingMember`], and the hub imports
//! no module but `model` and `store`. `update/mod.rs` re-exports them.

use serde::{Deserialize, Serialize};

use super::{MemberState, UnixMillis};

/// The most characters of the notes of an offer (section 10.1). The release
/// workflow checks the notes file, and the core cuts a longer text.
pub const MAX_UPDATE_NOTES_CHARS: usize = 600;

/// The state of the updater for the UI (section 4.1). `get_update_status`
/// returns it, and the event `update://changed` carries it in full.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct UpdateStatus {
    /// The version of the app that runs.
    pub current_version: String,
    /// `false`: this build has no public key (`plugins.updater` in
    /// `tauri.conf.json`, section 3). The app then sends no request.
    pub configured: bool,
    /// The switch "Check for updates" (section 5.2).
    pub auto_check: bool,
    /// The time and the result of the last check of this run of the app.
    pub last_check: Option<UpdateCheck>,
    pub offer: Option<UpdateOffer>,
    pub phase: UpdatePhase,
    /// The error of the last download or install that the user started.
    pub error: Option<String>,
    /// What the last install did, from `update.json` (section 7.4). Shown
    /// until the user closes it.
    pub last_install: Option<InstallResult>,
    /// The system of this computer, for the lines of section 9.2 that apply
    /// to one system ("On macOS also ..."). Issue U5: the UI does not guess
    /// it from the webview.
    pub system: UpdateSystem,
    /// Issue #604: the macOS program has the ad-hoc signature, for the row
    /// "`Confirm`, remote access on" of section 9.2. The core reads it from
    /// the code signature of its own program (`update/signature.rs`).
    /// Absent: not macOS, or not known; the dialog then shows the general
    /// sentence of the row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub ad_hoc_signature: Option<bool>,
}

/// The system of the computer (section 4.1, issue U5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum UpdateSystem {
    Macos,
    Windows,
    Linux,
    Other,
}

impl UpdateSystem {
    /// The system that this build runs on.
    pub fn of_this_computer() -> Self {
        match std::env::consts::OS {
            "macos" => Self::Macos,
            "windows" => Self::Windows,
            "linux" => Self::Linux,
            _ => Self::Other,
        }
    }
}

impl UpdateStatus {
    /// The status with no check, no offer and no error: the phase `Idle`.
    pub fn idle(current_version: impl Into<String>, configured: bool, auto_check: bool) -> Self {
        Self {
            current_version: current_version.into(),
            configured,
            auto_check,
            last_check: None,
            offer: None,
            phase: UpdatePhase::Idle,
            error: None,
            last_install: None,
            system: UpdateSystem::of_this_computer(),
            ad_hoc_signature: None,
        }
    }
}

/// The time and the result of one check (section 5.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct UpdateCheck {
    pub at: UnixMillis,
    pub ok: bool,
}

/// A newer version that the check found (sections 4.1 and 5.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct UpdateOffer {
    pub version: String,
    /// RFC 3339, from `latest.json`.
    pub date: Option<String>,
    /// Plain text, at most [`MAX_UPDATE_NOTES_CHARS`] characters. The UI
    /// does not render it as Markdown and makes no link of it.
    pub notes: Option<String>,
    pub action: UpdateAction,
    /// The user chose "Skip this version" for this version.
    pub skipped: bool,
    /// The place of the app that section 9.2 shows: the `.app` bundle on
    /// macOS, the file of `$APPIMAGE`, else the program. Only for the
    /// reasons `no_write_access`, `shared_place` and `app_image_missing`;
    /// `None` for each other action (issue U5). The status is desktop only
    /// (section 4.2), so no phone gets the path.
    pub path: Option<String>,
}

/// What the app can do with an offer in the place where it runs (section 6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UpdateAction {
    /// The app downloads the package and installs it itself.
    Install,
    /// The app opens the release page; the user installs by hand.
    OpenPage { reason: OpenPageReason },
}

/// Why the app opens the release page in place of an install (section 6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum OpenPageReason {
    /// A `.deb` updates by download.
    DebPackage,
    /// A DMG or a translocated app: move it to Applications.
    ReadOnlyPlace,
    /// The user, or macOS, does not let the app change its files.
    NoWriteAccess,
    /// Another account on the computer can change the file of the app or a
    /// folder above it (`platform::others_can_change`).
    SharedPlace,
    /// The file of `$APPIMAGE` is not there.
    AppImageMissing,
    /// A build that the app cannot identify.
    UnknownPackage,
}

/// The step of the updater (section 7).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UpdatePhase {
    Idle,
    Checking,
    /// `total` is `None` when the server sends no length.
    Downloading {
        done: u64,
        total: Option<u64>,
    },
    /// Downloaded; the user must answer. The list can be empty.
    Confirm {
        working: Vec<WorkingMember>,
    },
    /// The hold is on; the agents finish their work.
    Waiting {
        working: Vec<WorkingMember>,
    },
    /// The core stops; no way back.
    Installing,
    /// The app could not be put back (section 7.2). `text` is a fixed
    /// sentence for the log; the UI shows its own text with
    /// `previous_app`, the path of the earlier app that the plugin names
    /// (issue U5). The UI does not read a path from `text`.
    Broken {
        text: String,
        #[serde(rename = "previousApp")]
        previous_app: Option<String>,
    },
}

/// An agent that works while the updater waits (sections 7 and 7.1): an
/// active agent, also the moderator, with an `in_turn` delivery or the state
/// `starting`, `running`, `needs_approval` or `compacting`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct WorkingMember {
    /// The name of the room.
    pub room: String,
    /// The name of the member.
    pub member: String,
    pub state: MemberState,
}

/// What the last install did, from `update.json` (section 7.4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InstallResult {
    Updated {
        from: String,
        to: String,
    },
    Failed {
        from: String,
        to: String,
        text: String,
    },
}

/// The answer of `confirm_update` (section 4.2): restart now, or when no
/// agent works.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum ConfirmWhen {
    Now,
    WhenIdle,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_json_has_the_forms_of_the_design() {
        let status = UpdateStatus {
            last_check: Some(UpdateCheck { at: 5, ok: false }),
            offer: Some(UpdateOffer {
                version: "0.3.0".into(),
                date: None,
                notes: Some("Fixes.".into()),
                action: UpdateAction::OpenPage {
                    reason: OpenPageReason::DebPackage,
                },
                skipped: false,
                path: None,
            }),
            phase: UpdatePhase::Confirm {
                working: vec![WorkingMember {
                    room: "billing".into(),
                    member: "impl".into(),
                    state: MemberState::NeedsApproval,
                }],
            },
            last_install: Some(InstallResult::Failed {
                from: "0.2.0".into(),
                to: "0.3.0".into(),
                text: "no".into(),
            }),
            system: UpdateSystem::Macos,
            ad_hoc_signature: Some(true),
            ..UpdateStatus::idle("0.2.0", false, true)
        };
        assert_eq!(
            serde_json::to_value(&status).unwrap(),
            json!({
                "currentVersion": "0.2.0", "configured": false, "autoCheck": true,
                "lastCheck": { "at": 5, "ok": false },
                "offer": { "version": "0.3.0", "date": null, "notes": "Fixes.",
                    "action": { "kind": "open_page", "reason": "deb_package" },
                    "skipped": false, "path": null },
                "phase": { "kind": "confirm", "working": [
                    { "room": "billing", "member": "impl", "state": "needs_approval" }] },
                "error": null,
                "lastInstall": { "kind": "failed", "from": "0.2.0", "to": "0.3.0", "text": "no" },
                "system": "macos", "adHocSignature": true
            })
        );
        assert_eq!(
            serde_json::to_value(UpdatePhase::Broken {
                text: "the app could not be put back".into(),
                previous_app: Some("/Applications/old.app".into()),
            })
            .unwrap(),
            json!({ "kind": "broken", "text": "the app could not be put back",
                "previousApp": "/Applications/old.app" })
        );
        assert_eq!(
            serde_json::to_value(UpdatePhase::Downloading {
                done: 12,
                total: None
            })
            .unwrap(),
            json!({ "kind": "downloading", "done": 12, "total": null })
        );
        assert_eq!(
            serde_json::to_value(UpdateAction::Install).unwrap(),
            json!({ "kind": "install" })
        );
        assert_eq!(
            serde_json::from_value::<ConfirmWhen>(json!("when_idle")).unwrap(),
            ConfirmWhen::WhenIdle
        );
    }

    #[test]
    fn idle_has_no_check_no_offer_and_no_error() {
        let status = UpdateStatus::idle("1.0.0", true, false);
        assert_eq!(status.phase, UpdatePhase::Idle);
        assert!(status.offer.is_none() && status.last_check.is_none());
        assert!(status.error.is_none() && status.last_install.is_none());
        assert!(status.configured && !status.auto_check);
    }
}
