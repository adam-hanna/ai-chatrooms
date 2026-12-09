//! The rows of the hub tables (`docs/design.md`, section 2.1;
//! `docs/design-m2.md`, section 3.3). The store maps each SQL row to one of
//! these types.

use serde::{Deserialize, Serialize};

use super::{
    CatchUpKind, DecisionAction, DeliveryState, Effort, Hold, InputId, LaunchEnv, MemberErrorKind,
    MemberId, MemberKind, MemberState, MessageKind, PauseReason, PermissionPreset, ProviderId,
    RoomEventKind, RoomId, RoomSettings, RoomState, Route, RoutingState, Seq, TurnId, UnixMillis,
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
    /// The base of each worktree. `None`: `HEAD` of the repository.
    pub base_branch: Option<String>,
    /// The guardrail limits (PRD 7.5). An M1 row has the defaults.
    pub settings: RoomSettings,
    /// `Some` only when `state` is `Paused`.
    pub pause_reason: Option<PauseReason>,
    /// The room is quiet (`docs/design-m2.md`, section 5.5).
    pub quiet: bool,
    /// The last `seq` that the human saw. It never moves back.
    pub read_seq: Seq,
    /// The delivery turns since the room was made (the turn budget).
    pub turns_used: u32,
    /// Raised at each change of the roster (`docs/design-m2.md`, section 7.1).
    pub roster_rev: u32,
    /// Raised at each change of the brief.
    pub brief_rev: u32,
    /// The `seq` of an open close proposal (`docs/design-m2.md`, section 5.8).
    pub close_proposal: Option<Seq>,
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
    /// `Some`: the worktree is on, at this path (`docs/design-m2.md`,
    /// section 9). `cwd` is then the same path.
    pub worktree_path: Option<String>,
    /// The branch of the worktree.
    pub branch: Option<String>,
    /// What the first turn of a late joiner holds.
    pub catch_up: CatchUp,
    /// The revisions of the roster and the brief that the agent has
    /// (`docs/design-m2.md`, section 7.1).
    pub seen: ContextRevs,
}

/// What the first turn of a late joiner holds (PRD F2): `members.catch_up_json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct CatchUp {
    pub kind: CatchUpKind,
    /// The count of messages for `LastMessages`, 1 to 50. 0 for the other
    /// kinds.
    pub count: u32,
}

/// The revisions of the roster and the brief: `members.seen_json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextRevs {
    pub roster: u32,
    pub brief: u32,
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
    /// Set only when `state` is `Held`. An M1 `status_json` has none.
    #[serde(default)]
    pub hold: Option<Hold>,
}

impl MemberStatus {
    /// A status with this state, no error, no route and no hold.
    pub fn new(state: MemberState) -> Self {
        Self {
            state,
            error: None,
            route: None,
            hold: None,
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
    /// The delivery to the moderator of rule 4 (PRD 7.2).
    pub needs_routing: bool,
    /// The moderator ended a turn with it undecided one time
    /// (`docs/design-m2.md`, section 5.4).
    pub reflagged: bool,
    /// The moderator that routed the message to this recipient.
    pub routed_by: Option<MemberId>,
    /// The note of that route.
    pub route_note: Option<String>,
}

/// The decision about one message that needed routing (PRD 7.3): a row of
/// `routing_decisions`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutingDecision {
    pub room_id: RoomId,
    pub seq: Seq,
    pub decided_by: MemberId,
    pub action: DecisionAction,
    /// The recipients of a route. Empty for the other actions.
    pub to: Vec<MemberId>,
    /// The note of a route, or the reason of a dismiss.
    pub note: Option<String>,
    pub decided_at: UnixMillis,
}

/// A row of `room_events` (`docs/design-m2.md`, section 3.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomEvent {
    pub id: i64,
    pub room_id: RoomId,
    /// The last `seq` of the room when the event occurred.
    pub at_seq: Seq,
    pub kind: RoomEventKind,
    pub created_at: UnixMillis,
}
