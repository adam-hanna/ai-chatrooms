//! The rows of the hub tables (`docs/design.md`, section 2.1;
//! `docs/design-m2.md`, section 3.3; `docs/design-m3.md`, section 3.3). The
//! store maps each SQL row to one of these types.

use serde::{Deserialize, Serialize};

use super::{
    AgentSettings, ApprovalId, ApprovalState, CatchUpKind, ContextPolicy, ContextReport,
    DecisionAction, DeliveryState, Effort, Hold, InputId, LaunchEnv, MemberErrorKind, MemberId,
    MemberKind, MemberState, MessageKind, PauseReason, PermissionId, PermissionPreset, ProviderId,
    QueuedContext, RoomEventKind, RoomId, RoomSettings, RoomState, Route, RoutingState, Seq,
    SessionId, TurnId, UnixMillis,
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
    /// M5: the counted delivery turns of the moderator since M5
    /// (`docs/design-m5.md`, section 8.1). They also count in `turns_used`.
    pub moderator_turns: u32,
    /// Issue #500 (`docs/design-m3.md`, section 19): the room switch "Full
    /// auto for every agent". Each active agent that is not the moderator
    /// then runs on Full auto ([`Member::effective_preset`]). Only the hub
    /// writes it.
    pub full_auto: bool,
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
    /// The description of the agent for the other members, in the third
    /// person (issue #428; `docs/design-m5.md`, section 11.1). Empty: none.
    /// Empty for the human and for each row of an earlier version.
    pub about: String,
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
    /// The revisions of the roster, the brief and the prompt that the agent
    /// has (`docs/design-m2.md`, section 7.1; `docs/design-m3.md`, section
    /// 11.4).
    pub seen: ContextRevs,
    // M3 (`docs/design-m3.md`, section 3.3).
    /// `NULL` in an M1 or M2 row: `Restart` for the moderator, else
    /// `Compact` ([`ContextPolicy::default_for`]).
    pub context_policy: ContextPolicy,
    /// Percent. `NULL` in an M1 or M2 row: 75.
    pub compact_threshold: u8,
    /// Raised at each change of the prompt or the role (section 11.4).
    pub prompt_rev: u32,
    /// The vendor ID of an adopted session (section 9). It stays as a
    /// record after the adoption.
    pub adopt_session: Option<SessionId>,
    // M5 (`docs/design-m5.md`, section 8.1).
    /// The `roster_rev` of the room when the role or the prompt of this
    /// member last changed, or when it joined (section 12.3). An agent gets
    /// the prompt of this member in its next turn input when it has seen an
    /// earlier roster.
    pub roster_at: u32,
    /// Raised at each replace of the moderator (section 10.2). The session
    /// row of the member has the value that its start read: a session with a
    /// lower value was replaced.
    pub replace_count: u32,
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

/// The revisions of the roster, the brief and the prompt:
/// `members.seen_json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextRevs {
    pub roster: u32,
    pub brief: u32,
    /// M3 (`docs/design-m3.md`, section 11.4). An M2 row has none.
    #[serde(default)]
    pub prompt: u32,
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
    /// M3: the last context report, kept in every state
    /// (`docs/design-m3.md`, section 8.1).
    #[serde(default)]
    pub context: Option<ContextReport>,
    /// M3: a compaction or a restart waits for idle (section 8.2).
    #[serde(default)]
    pub queued: Option<QueuedContext>,
    /// Issue #500 (`docs/design-m3.md`, section 19.4): the preset that the
    /// process of the agent has now, as the supervisor knows it. It differs
    /// from the effective preset of the row between an Edit or a change of
    /// the room switch and the step that applies it (at the end of the
    /// running turn, or at the reload of the process). `None` with no
    /// process that can run a turn (`stopped`, `error`), and in a status of
    /// an earlier version.
    #[serde(default)]
    pub process_preset: Option<PermissionPreset>,
}

impl Member {
    /// The preset that a launch of this member uses. Issue #361 (PRD 6.4,
    /// F15 of the review): a row with no preset never runs on Full auto. The
    /// hub writes the preset of each agent since M1 (#101), so only a
    /// changed or damaged row has none. It gets the default preset of PRD
    /// 6.4, "Edit in worktree", which is narrower than Full auto. The agent
    /// form shows the same preset ([`Self::agent_settings`]).
    pub fn launch_preset(&self) -> PermissionPreset {
        self.permission_preset
            .unwrap_or(PermissionPreset::EditWorktree)
    }

    /// The preset that this member runs with (issue #500;
    /// `docs/design-m3.md`, section 19.2). The moderator always runs on Ask
    /// (`docs/design-m5.md`, section 10.1). Another agent runs on Full auto
    /// while the room switch is on, else on its own preset
    /// ([`Self::launch_preset`]). The row keeps its own preset, so the switch
    /// off gives it back. Each reader of a preset that decides how an agent
    /// runs, or shows how it runs, uses this function.
    pub fn effective_preset(&self, room_full_auto: bool) -> PermissionPreset {
        if self.is_moderator {
            PermissionPreset::Ask
        } else if room_full_auto {
            PermissionPreset::FullAuto
        } else {
            self.launch_preset()
        }
    }

    /// The settings of an agent (`docs/design-m3.md`, section 3.2). A row
    /// with no preset gives [`Self::launch_preset`], as the launch does.
    pub fn agent_settings(&self) -> AgentSettings {
        AgentSettings {
            role: self.role.clone(),
            about: self.about.clone(),
            prompt: self.prompt.clone(),
            model: self.model.clone(),
            effort: self.effort,
            permission_preset: self.launch_preset(),
            context_policy: self.context_policy,
            compact_threshold: self.compact_threshold,
        }
    }
}

impl MemberStatus {
    /// A status with this state, no error, no route and no hold.
    pub fn new(state: MemberState) -> Self {
        Self {
            state,
            error: None,
            route: None,
            hold: None,
            context: None,
            queued: None,
            process_preset: None,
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
    /// The note of a route, or the reason of a dismiss. M5: the reason of a
    /// gate decision.
    pub note: Option<String>,
    pub decided_at: UnixMillis,
    /// M5: the `seq` of the decision notice of a redirect or a refusal
    /// (`docs/design-m5.md`, section 5.4). `None` in rows of M2 to M4 and for
    /// `allow`.
    pub notice_seq: Option<Seq>,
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

/// A row of `approvals` (`docs/design-m3.md`, sections 3.3 and 4.1). A
/// supervisor table. `Debug` prints no input, no note and no reason.
#[derive(Clone, PartialEq, Eq)]
pub struct Approval {
    pub id: ApprovalId,
    pub member_id: MemberId,
    pub room_id: RoomId,
    pub turn_id: Option<TurnId>,
    /// The ID of the driver.
    pub permission_id: PermissionId,
    pub tool: String,
    pub input_json: String,
    pub match_key: String,
    pub note: Option<String>,
    pub state: ApprovalState,
    /// An "Always allow" rule (with `state` `Allowed`).
    pub remember: bool,
    /// The deny reason.
    pub reason: Option<String>,
    pub created_at: UnixMillis,
    pub answered_at: Option<UnixMillis>,
    /// The user removed the rule.
    pub revoked_at: Option<UnixMillis>,
    /// #499: the shell line that a prefix rule can match, from the driver.
    pub shell_line: Option<String>,
    /// #499: after Allow, the command runs with no sandbox.
    pub unsandboxed: bool,
    /// #499: the starts of a prefix rule. `None`: an exact rule (each rule of
    /// `v0.1.0`), or a row that is not a rule.
    pub rule_starts: Option<Vec<Vec<String>>>,
}

impl std::fmt::Debug for Approval {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Approval")
            .field("id", &self.id)
            .field("member_id", &self.member_id)
            .field("permission_id", &self.permission_id)
            .field("state", &self.state)
            .field("remember", &self.remember)
            .field("revoked_at", &self.revoked_at)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(preset: Option<PermissionPreset>, is_moderator: bool) -> Member {
        Member {
            id: MemberId::from("m"),
            room_id: RoomId::from("r"),
            name: "a".to_owned(),
            kind: MemberKind::Agent,
            role: String::new(),
            about: String::new(),
            is_moderator,
            provider: None,
            model: None,
            effort: None,
            prompt: String::new(),
            permission_preset: preset,
            launch_env: LaunchEnv::Native,
            cwd: None,
            status: MemberStatus::new(MemberState::Idle),
            joined_seq: 0,
            removed_at: None,
            worktree_path: None,
            branch: None,
            catch_up: CatchUp::default(),
            seen: ContextRevs::default(),
            context_policy: ContextPolicy::default(),
            compact_threshold: 75,
            prompt_rev: 0,
            adopt_session: None,
            roster_at: 0,
            replace_count: 0,
        }
    }

    /// Issue #500 (`docs/design-m3.md`, section 19.2): the room switch gives
    /// each agent Full auto, never the moderator; off gives the own preset,
    /// and a row with no preset "Edit in worktree" (#361).
    #[test]
    fn the_effective_preset_follows_the_room_switch_but_not_for_the_moderator() {
        use PermissionPreset::{Ask, EditWorktree, FullAuto};
        for own in [Some(Ask), Some(EditWorktree), Some(FullAuto), None] {
            let member = agent(own, false);
            assert_eq!(member.effective_preset(true), FullAuto, "{own:?}");
            assert_eq!(member.effective_preset(false), member.launch_preset());
            // The switch never changes the row or its settings.
            assert_eq!(
                member.agent_settings().permission_preset,
                member.launch_preset()
            );
            let moderator = agent(own, true);
            assert_eq!(moderator.effective_preset(true), Ask, "{own:?}");
            assert_eq!(moderator.effective_preset(false), Ask, "{own:?}");
        }
        assert_eq!(agent(None, false).effective_preset(false), EditWorktree);
    }
}
