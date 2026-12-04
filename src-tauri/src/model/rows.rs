//! The rows of the hub tables (`docs/design.md`, section 2.1). The store maps
//! each SQL row to one of these types.

use serde::{Deserialize, Serialize};

use super::{
    DeliveryState, Effort, InputId, LaunchEnv, MemberErrorKind, MemberId, MemberKind, MemberState,
    MessageKind, PermissionPreset, ProviderId, RoomId, RoomState, Route, RoutingState, Seq, TurnId,
    UnixMillis,
};

/// A room.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Room {
    pub id: RoomId,
    /// Unique among the rooms.
    pub name: String,
    pub brief: String,
    /// The repository of the room. M1 runs each agent in it.
    pub repo_path: Option<String>,
    pub state: RoomState,
    /// The `seq` of the next message. The last `seq` is `next_seq - 1`.
    pub next_seq: Seq,
    pub created_at: UnixMillis,
}

/// A member of a room: an agent or the human.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub id: MemberId,
    pub room_id: RoomId,
    /// Unique in the room. Matches `[a-z0-9-]{1,24}`.
    pub name: String,
    pub kind: MemberKind,
    pub role: String,
    pub is_moderator: bool,
    /// `None` for the human.
    pub provider: Option<ProviderId>,
    /// `None`: the default of the CLI.
    pub model: Option<String>,
    /// `None`: the default of the CLI.
    pub effort: Option<Effort>,
    /// The prompt of the agent. Empty for the human.
    pub prompt: String,
    /// `None` for the human. M1 writes `FullAuto` for each agent.
    pub permission_preset: Option<PermissionPreset>,
    pub launch_env: LaunchEnv,
    /// The working directory of the agent. `None` for the human.
    pub cwd: Option<String>,
    pub status: MemberStatus,
    /// The last `seq` of the room when the member joined.
    pub joined_seq: Seq,
    pub removed_at: Option<UnixMillis>,
}

/// The state of a member with the facts that the UI shows beside it. The store
/// keeps `state` in `members.state`, and `error` and `route` in
/// `members.status_json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemberStatus {
    pub state: MemberState,
    /// Set only when `state` is `Error`.
    pub error: Option<MemberError>,
    /// From `SessionReady`.
    pub route: Option<Route>,
}

impl MemberStatus {
    /// A status with this state, no error and no route.
    pub fn new(state: MemberState) -> Self {
        Self {
            state,
            error: None,
            route: None,
        }
    }
}

/// The error of a member in the state `error`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct MemberError {
    pub kind: MemberErrorKind,
    /// A text for the user. For `LoginNeeded` it holds the login command.
    pub message: String,
}

/// A message of the room log (PRD 7.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub room_id: RoomId,
    pub seq: Seq,
    pub from: MemberId,
    /// The recipients, after the expansion of `all`.
    pub to: Vec<MemberId>,
    pub kind: MessageKind,
    pub body: String,
    pub reply_to: Option<Seq>,
    pub depth: u32,
    pub urgent: bool,
    pub routing_state: RoutingState,
    /// M1 leaves it empty (`docs/design.md`, section 4.1, step 3).
    pub sent_in_turn: Option<TurnId>,
    pub created_at: UnixMillis,
}

/// The delivery of one message to one recipient (PRD 7.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delivery {
    pub room_id: RoomId,
    pub seq: Seq,
    pub recipient: MemberId,
    pub state: DeliveryState,
    pub attempts: u32,
    /// The turn input that carries it.
    pub input_id: Option<InputId>,
    /// Set when the turn completes.
    pub turn_id: Option<TurnId>,
}
