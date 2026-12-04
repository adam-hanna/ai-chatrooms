//! The payload types of the UI boundary (`docs/design.md`, section 8.1).
//!
//! `ts-rs` generates a TypeScript type from each type here into
//! `src/bindings/`. Each struct has camelCase fields. An enum value is
//! snake_case text. An integer is a `number`.
//!
//! The `from_*` functions map a row to its view. They copy fields and hold no
//! rule, so that the hub and the commands make the same view.

use serde::{Deserialize, Serialize};

use super::{
    CredentialState, Effort, Member, MemberError, MemberId, MemberKind, MemberState, Message,
    MessageKind, PermissionPreset, ProviderId, Room, RoomId, RoomState, Route, RoutingState, Seq,
    StopReason, TurnId, UnixMillis,
};

/// A room as the UI shows it in a list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct RoomSummary {
    pub id: RoomId,
    pub name: String,
    pub brief: String,
    pub repo_path: Option<String>,
    pub state: RoomState,
    /// The `seq` of the last message, or 0 when the room has none.
    pub last_seq: Seq,
    pub created_at: UnixMillis,
}

impl RoomSummary {
    /// The summary of a room row.
    pub fn from_room(room: &Room) -> Self {
        Self {
            id: room.id.clone(),
            name: room.name.clone(),
            brief: room.brief.clone(),
            repo_path: room.repo_path.clone(),
            state: room.state,
            last_seq: room.next_seq - 1,
            created_at: room.created_at,
        }
    }
}

/// A member as the UI shows it. `member://changed` carries the full value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct MemberView {
    pub id: MemberId,
    pub room_id: RoomId,
    pub name: String,
    pub kind: MemberKind,
    pub role: String,
    pub provider: Option<ProviderId>,
    pub model: Option<String>,
    pub effort: Option<Effort>,
    pub permission_preset: Option<PermissionPreset>,
    pub state: MemberState,
    pub error: Option<MemberError>,
    pub route: Option<Route>,
    /// The count of deliveries to this member in `pending`.
    pub pending_deliveries: u32,
    /// The member left the room. `get_room` also returns a removed member,
    /// so that the UI can show the name of each sender. M1 removes no member.
    pub removed: bool,
}

impl MemberView {
    /// The view of a member row with its count of pending deliveries.
    pub fn from_member(member: &Member, pending_deliveries: u32) -> Self {
        Self {
            id: member.id.clone(),
            room_id: member.room_id.clone(),
            name: member.name.clone(),
            kind: member.kind,
            role: member.role.clone(),
            provider: member.provider.clone(),
            model: member.model.clone(),
            effort: member.effort,
            permission_preset: member.permission_preset,
            state: member.status.state,
            error: member.status.error.clone(),
            route: member.status.route,
            pending_deliveries,
            removed: member.removed_at.is_some(),
        }
    }
}

/// A message as the UI shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct MessageView {
    pub room_id: RoomId,
    pub seq: Seq,
    /// A member ID.
    pub from: MemberId,
    /// Member IDs.
    pub to: Vec<MemberId>,
    pub kind: MessageKind,
    pub body: String,
    pub reply_to: Option<Seq>,
    pub depth: u32,
    pub urgent: bool,
    pub routing_state: RoutingState,
    /// The recipients whose delivery is `failed`. The UI shows "not delivered".
    pub failed_for: Vec<MemberId>,
    pub created_at: UnixMillis,
}

impl MessageView {
    /// The view of a message row with the recipients whose delivery failed.
    pub fn from_message(message: &Message, failed_for: Vec<MemberId>) -> Self {
        Self {
            room_id: message.room_id.clone(),
            seq: message.seq,
            from: message.from.clone(),
            to: message.to.clone(),
            kind: message.kind,
            body: message.body.clone(),
            reply_to: message.reply_to,
            depth: message.depth,
            urgent: message.urgent,
            routing_state: message.routing_state,
            failed_for,
            created_at: message.created_at,
        }
    }
}

/// A room with its members.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct RoomSnapshot {
    pub room: RoomSummary,
    pub members: Vec<MemberView>,
}

/// The input of `create_room`. A room template shares this type (PRD 10).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct NewRoom {
    pub name: String,
    pub brief: String,
    /// An absolute path of a directory. M1 runs each agent in it.
    pub repo_path: String,
    pub agents: Vec<NewAgent>,
}

/// One agent of a [`NewRoom`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct NewAgent {
    /// Matches `[a-z0-9-]{1,24}`. Not `all` or `human`.
    pub name: String,
    pub role: String,
    pub provider: ProviderId,
    /// `None`: the default of the CLI.
    pub model: Option<String>,
    /// `None`: the default of the CLI.
    pub effort: Option<Effort>,
    pub prompt: String,
}

/// A message to send. The UI sends it with `post_message`. The bus tool `send`
/// makes one from its arguments (the tool arguments are snake_case JSON,
/// `docs/design.md`, section 5.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct MessageDraft {
    /// Member names. `all` means each agent. A leading `@` is ignored.
    pub to: Vec<String>,
    pub body: String,
    /// `None`: `message`.
    pub kind: Option<MessageKind>,
    pub reply_to: Option<Seq>,
}

/// The answer to a post.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct PostReceipt {
    pub seq: Seq,
    /// The names of the members that get a turn. Empty when nobody does. The
    /// bus tool `send` returns these names as `delivered_to`.
    pub delivered_to: Vec<String>,
    /// True when `to` names the human. The human gets no delivery and no
    /// turn, and is never in `delivered_to`, but sees the message in the
    /// room. The bus tool `send` returns it as `to_human`
    /// (`docs/design.md`, section 5.2).
    pub to_human: bool,
}

/// The kind of an [`ActivityEvent`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum ActivityKind {
    TurnStarted,
    Text,
    ToolCall,
    ToolResult,
    TurnCompleted,
    Error,
}

/// One driver event of a turn, for the UI (`member://activity`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct ActivityEvent {
    pub room_id: RoomId,
    pub member_id: MemberId,
    pub turn_id: Option<TurnId>,
    pub kind: ActivityKind,
    /// The text of `Text` (deltas joined for at most 50 ms) and of `Error`.
    pub text: Option<String>,
    /// The tool name of `ToolCall` and `ToolResult`.
    pub tool: Option<String>,
    /// The result of `ToolResult`.
    pub ok: Option<bool>,
    /// The stop reason of `TurnCompleted`.
    pub stop: Option<StopReason>,
}

/// Is the CLI of a provider installed?
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ProviderInstall {
    Installed {
        path: String,
        version: String,
    },
    NotFound,
    /// The override variable or the setting names a path that does not exist.
    ConfiguredPathMissing {
        path: String,
    },
}

/// The status of one provider (`docs/design.md`, section 6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct ProviderStatus {
    pub id: ProviderId,
    pub display_name: String,
    pub install: ProviderInstall,
    /// The flags that the driver needs and `--help` does not declare.
    pub missing_flags: Vec<String>,
    pub credential: CredentialState,
    pub login_command: String,
    /// The login-shell probe failed. The core uses the environment of the app.
    pub probe_failed: bool,
    /// Installed, no missing flag, and on the subscription login (M1).
    pub usable: bool,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::model::{LaunchEnv, MemberErrorKind, MemberStatus};

    fn member() -> Member {
        Member {
            id: MemberId::from("m1"),
            room_id: RoomId::from("r1"),
            name: "impl".into(),
            kind: MemberKind::Agent,
            role: "implementer".into(),
            is_moderator: false,
            provider: Some(ProviderId::from("p1")),
            model: None,
            effort: Some(Effort::High),
            prompt: "p".into(),
            permission_preset: Some(PermissionPreset::FullAuto),
            launch_env: LaunchEnv::Native,
            cwd: Some("/repo".into()),
            status: MemberStatus {
                state: MemberState::Error,
                error: Some(MemberError {
                    kind: MemberErrorKind::LoginNeeded,
                    message: "log in".into(),
                }),
                route: Some(Route::Subscription),
            },
            joined_seq: 0,
            removed_at: None,
        }
    }

    #[test]
    fn member_view_has_the_camel_case_fields_of_the_design() {
        let value = serde_json::to_value(MemberView::from_member(&member(), 2)).unwrap();
        assert_eq!(
            value,
            json!({
                "id": "m1", "roomId": "r1", "name": "impl", "kind": "agent",
                "role": "implementer", "provider": "p1", "model": null, "effort": "high",
                "permissionPreset": "full_auto", "state": "error",
                "error": { "kind": "login_needed", "message": "log in" },
                "route": "subscription", "pendingDeliveries": 2, "removed": false
            })
        );
    }

    #[test]
    fn member_view_says_when_the_member_left_the_room() {
        let mut left = member();
        assert!(!MemberView::from_member(&left, 0).removed);
        left.removed_at = Some(7);
        assert!(MemberView::from_member(&left, 0).removed);
    }

    #[test]
    fn room_summary_gives_the_last_seq() {
        let room = Room {
            id: RoomId::from("r1"),
            name: "n".into(),
            brief: String::new(),
            repo_path: None,
            state: RoomState::Running,
            next_seq: 1,
            created_at: 5,
        };
        let value = serde_json::to_value(RoomSummary::from_room(&room)).unwrap();
        assert_eq!(
            value,
            json!({ "id": "r1", "name": "n", "brief": "", "repoPath": null,
                    "state": "running", "lastSeq": 0, "createdAt": 5 })
        );
    }

    #[test]
    fn provider_install_is_tagged_by_state() {
        assert_eq!(
            serde_json::to_value(ProviderInstall::NotFound).unwrap(),
            json!({ "state": "not_found" })
        );
        assert_eq!(
            serde_json::to_value(ProviderInstall::Installed {
                path: "/bin/x".into(),
                version: "1".into()
            })
            .unwrap(),
            json!({ "state": "installed", "path": "/bin/x", "version": "1" })
        );
        assert_eq!(
            serde_json::to_value(ProviderInstall::ConfiguredPathMissing { path: "/x".into() })
                .unwrap(),
            json!({ "state": "configured_path_missing", "path": "/x" })
        );
    }

    #[test]
    fn message_draft_reads_the_json_of_the_ui() {
        let draft: MessageDraft = serde_json::from_value(json!({
            "to": ["impl"], "body": "b", "kind": null, "replyTo": 3
        }))
        .unwrap();
        assert_eq!(
            draft,
            MessageDraft {
                to: vec!["impl".into()],
                body: "b".into(),
                kind: None,
                reply_to: Some(3)
            }
        );
    }
}
