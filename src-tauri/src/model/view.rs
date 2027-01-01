//! The payload types of the UI boundary (`docs/design.md`, section 8.1;
//! `docs/design-m2.md`, section 3.5; `docs/design-m3.md`, section 3.5;
//! `docs/design-m4.md`, section 3.2).
//!
//! `ts-rs` generates a TypeScript type from each type here into
//! `src/bindings/`. Each struct has camelCase fields. An enum value is
//! snake_case text. An integer is a `number`. A field that M2 added to an M1
//! type has `#[serde(default)]`, so that an M1 value still reads.
//!
//! The `from_*` functions map a row to its view. They copy fields and hold no
//! rule, so that the hub and the commands make the same view.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{
    CatchUp, ContextPolicy, ContextReport, CredentialState, DEFAULT_COMPACT_THRESHOLD,
    DecisionAction, Effort, Hold, Member, MemberError, MemberId, MemberKind, MemberState, Message,
    MessageKind, PauseReason, PermissionPreset, ProviderId, QueuedContext, Room, RoomId,
    RoomSettings, RoomState, Route, RoutingDecision, RoutingState, Seq, SessionId, StopReason,
    TemplateId, TurnEventKind, TurnId, TurnState, TurnTrigger, UnixMillis, WaitReason,
};

/// The serde default of a threshold with no value.
fn default_compact_threshold() -> u8 {
    DEFAULT_COMPACT_THRESHOLD
}

/// The serde default of `NewAgent.permission_preset` (PRD 6.4): a template
/// of M2 with no such field reads as Edit in worktree.
fn default_preset() -> PermissionPreset {
    PermissionPreset::EditWorktree
}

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
    #[serde(default)]
    pub base_branch: Option<String>,
    #[serde(default)]
    pub settings: RoomSettings,
    /// `Some` only when the room is paused.
    #[serde(default)]
    pub pause_reason: Option<PauseReason>,
    #[serde(default)]
    pub quiet: bool,
    /// The count of messages in `needs_human`.
    #[serde(default)]
    pub needs_routing: u32,
    /// The last `seq` that the human saw. Unread is `last_seq - read_seq`.
    #[serde(default)]
    pub read_seq: Seq,
    /// The `seq` of an open close proposal.
    #[serde(default)]
    pub close_proposal: Option<Seq>,
    /// The room has an active moderator.
    #[serde(default)]
    pub has_moderator: bool,
    /// M3: the count of active agents in `needs_approval`.
    #[serde(default)]
    pub needs_approval: u32,
    // M5 (`docs/design-m5.md`, section 6.3).
    /// The count of messages in `needs_routing`: they wait for the moderator.
    /// `needs_routing` above keeps its name and counts `needs_human`.
    #[serde(default)]
    pub waiting: u32,
    /// The counted delivery turns of the moderator since M5
    /// (`rooms.moderator_turns`).
    #[serde(default)]
    pub moderator_turns: u32,
    /// The counted delivery turns of the room (`rooms.turns_used`, the M2
    /// counter of the turn budget).
    #[serde(default)]
    pub turns_used: u32,
    /// Issue #500 (`docs/design-m3.md`, section 19): the room switch "Full
    /// auto for every agent" is on. `room://changed` carries it to the list
    /// of rooms.
    #[serde(default)]
    pub full_auto: bool,
    /// Issue #500 (`docs/design-m3.md`, section 19.4): an active agent
    /// still runs on a process with Full auto, but its effective preset is
    /// not Full auto any more (the room switch went off, or an Edit). The
    /// change applies when its turn ends. The list of rooms says so.
    #[serde(default)]
    pub full_auto_ending: bool,
}

impl RoomSummary {
    /// The summary of a room row. `members` is the roster of the room (a
    /// removed member does not count), and `needs_routing` the count of its
    /// messages in `needs_human` (`Store::needs_human_count`). `waiting` is 0:
    /// add the count of `Store::waiting_count` with [`Self::with_waiting`].
    pub fn from_room(room: &Room, members: &[Member], needs_routing: u32) -> Self {
        Self {
            id: room.id.clone(),
            name: room.name.clone(),
            brief: room.brief.clone(),
            repo_path: room.repo_path.clone(),
            state: room.state,
            last_seq: room.next_seq - 1,
            created_at: room.created_at,
            base_branch: room.base_branch.clone(),
            settings: room.settings,
            pause_reason: room.pause_reason,
            quiet: room.quiet,
            needs_routing,
            read_seq: room.read_seq,
            close_proposal: room.close_proposal,
            has_moderator: members
                .iter()
                .any(|member| member.is_moderator && member.removed_at.is_none()),
            needs_approval: needs_approval_count(members),
            waiting: 0,
            moderator_turns: room.moderator_turns,
            turns_used: room.turns_used,
            full_auto: room.full_auto,
            full_auto_ending: full_auto_ending(room, members),
        }
    }

    /// The summary with this count of messages in `needs_routing`
    /// (`Store::waiting_count`, M5).
    #[must_use]
    pub fn with_waiting(mut self, waiting: u32) -> Self {
        self.waiting = waiting;
        self
    }
}

/// Issue #500 (`docs/design-m3.md`, section 19.4): an active agent whose
/// process still has Full auto while its effective preset is another one.
/// The supervisor reports the preset of the process
/// (`MemberStatus::process_preset`).
pub fn full_auto_ending(room: &Room, members: &[Member]) -> bool {
    members.iter().any(|member| {
        member.kind == MemberKind::Agent
            && member.removed_at.is_none()
            && member.status.process_preset == Some(PermissionPreset::FullAuto)
            && member.effective_preset(room.full_auto) != PermissionPreset::FullAuto
    })
}

/// The count of active agents in `needs_approval` (`docs/design-m3.md`,
/// section 4.2). The hub emits `RoomChanged` when it changes.
pub fn needs_approval_count(members: &[Member]) -> u32 {
    let count = members
        .iter()
        .filter(|member| {
            member.kind == MemberKind::Agent
                && member.removed_at.is_none()
                && member.status.state == MemberState::NeedsApproval
        })
        .count();
    u32::try_from(count).unwrap_or(u32::MAX)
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
    /// The description of the agent for the other members (issue #428).
    /// Empty: none.
    #[serde(default)]
    pub about: String,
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
    /// so that the UI can show the name of each sender.
    pub removed: bool,
    #[serde(default)]
    pub is_moderator: bool,
    /// Set only when `state` is `held`.
    #[serde(default)]
    pub hold: Option<Hold>,
    /// The working directory of the agent.
    #[serde(default)]
    pub cwd: Option<String>,
    /// `Some`: the worktree is on.
    #[serde(default)]
    pub worktree_path: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
    /// The last `seq` of the room when the member joined.
    #[serde(default)]
    pub joined_seq: Seq,
    // M3 (`docs/design-m3.md`, section 3.5).
    #[serde(default)]
    pub context_policy: ContextPolicy,
    #[serde(default = "default_compact_threshold")]
    pub compact_threshold: u8,
    /// The last context report (the meter). `None`: not reported.
    #[serde(default)]
    pub context: Option<ContextReport>,
    #[serde(default)]
    pub queued: Option<QueuedContext>,
    /// `adopt_session` is set: the worktree is locked.
    #[serde(default)]
    pub adopted: bool,
    /// M5: the bytes of its prompt, for the size line of the dialog
    /// (`docs/design-m5.md`, section 6.3).
    #[serde(default)]
    pub prompt_bytes: u32,
    /// Issue #500 (`docs/design-m3.md`, section 19.4): the preset of the
    /// process of the agent now (`MemberStatus::process_preset`). The UI
    /// shows Full auto while the process still has it, also after the
    /// effective preset changed. `None`: no process that can run a turn.
    #[serde(default)]
    pub process_preset: Option<PermissionPreset>,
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
            about: member.about.clone(),
            provider: member.provider.clone(),
            model: member.model.clone(),
            effort: member.effort,
            permission_preset: member.permission_preset,
            state: member.status.state,
            error: member.status.error.clone(),
            route: member.status.route,
            pending_deliveries,
            removed: member.removed_at.is_some(),
            is_moderator: member.is_moderator,
            hold: member.status.hold,
            cwd: member.cwd.clone(),
            worktree_path: member.worktree_path.clone(),
            branch: member.branch.clone(),
            joined_seq: member.joined_seq,
            context_policy: member.context_policy,
            compact_threshold: member.compact_threshold,
            context: member.status.context,
            queued: member.status.queued,
            adopted: member.adopt_session.is_some(),
            prompt_bytes: u32::try_from(member.prompt.len()).unwrap_or(u32::MAX),
            process_preset: member.status.process_preset,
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
    /// The routing decision about the message, when it has one.
    #[serde(default)]
    pub decision: Option<RoutingDecisionView>,
}

impl MessageView {
    /// The view of a message row with the recipients whose delivery failed,
    /// and no decision. Add the decision with [`Self::with_decision`].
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
            decision: None,
        }
    }

    /// The view with this decision.
    #[must_use]
    pub fn with_decision(mut self, decision: Option<&RoutingDecision>) -> Self {
        self.decision = decision.map(RoutingDecisionView::from_decision);
        self
    }
}

/// The decision under a message in the timeline (PRD 11.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct RoutingDecisionView {
    /// A member ID.
    pub decided_by: MemberId,
    pub action: DecisionAction,
    /// Member IDs.
    pub to: Vec<MemberId>,
    pub note: Option<String>,
    pub decided_at: UnixMillis,
    /// M5: the `seq` of the decision notice of a redirect or a refusal
    /// (`docs/design-m5.md`, section 5.4).
    #[serde(default)]
    pub notice_seq: Option<Seq>,
}

impl RoutingDecisionView {
    /// The view of a decision row.
    pub fn from_decision(decision: &RoutingDecision) -> Self {
        Self {
            decided_by: decision.decided_by.clone(),
            action: decision.action,
            to: decision.to.clone(),
            note: decision.note.clone(),
            decided_at: decision.decided_at,
            notice_seq: decision.notice_seq,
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

/// The input of `create_room`. A room template shares this type (PRD 10):
/// there `name` and `repo_path` are suggestions that the wizard fills in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct NewRoom {
    pub name: String,
    pub brief: String,
    /// An absolute path of a directory. An agent with no worktree runs in it.
    pub repo_path: String,
    /// The base of each worktree. `None`: `HEAD`.
    #[serde(default)]
    pub base_branch: Option<String>,
    #[serde(default)]
    pub settings: RoomSettings,
    pub agents: Vec<NewAgent>,
    /// M5: the moderator of the room (`docs/design-m5.md`, section 6.3).
    /// `create_room` refuses `None` (`ModeratorRequired`). `None` occurs
    /// only in a template of an earlier version.
    #[serde(default)]
    pub moderator: Option<NewModerator>,
    /// Issue #500 (`docs/design-m3.md`, section 19): the room switch "Full
    /// auto for every agent". A template holds it. Absent in the JSON of an
    /// earlier version: off.
    #[serde(default)]
    pub full_auto: bool,
}

impl NewRoom {
    /// A spec of an earlier version in the form of M5 (`docs/design-m5.md`,
    /// sections 6.3 and 13.3). The first agent with `is_moderator` moves to
    /// `moderator`: its name, provider, model, effort, prompt, policy and
    /// threshold. It leaves `agents`. Each other `is_moderator` becomes
    /// false. A spec that has a moderator keeps it, and only its flags
    /// change. Pure: `get_template` and `room_template` call it.
    #[must_use]
    pub fn upgraded(mut self) -> NewRoom {
        if self.moderator.is_none()
            && let Some(index) = self.agents.iter().position(|agent| agent.is_moderator)
        {
            let agent = self.agents.remove(index);
            self.moderator = Some(NewModerator {
                name: agent.name,
                settings: ModeratorSettings {
                    provider: agent.provider,
                    model: agent.model,
                    effort: agent.effort,
                    about: agent.about,
                    prompt: agent.prompt,
                    context_policy: agent.context_policy,
                    compact_threshold: agent.compact_threshold,
                },
            });
        }
        for agent in &mut self.agents {
            agent.is_moderator = false;
        }
        self
    }
}

/// M5: the moderator of a [`NewRoom`] (`docs/design-m5.md`, section 6.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct NewModerator {
    /// Matches `[a-z0-9-]{1,24}`. Not `all` or `human`. The default is
    /// `DEFAULT_MODERATOR_NAME`.
    pub name: String,
    pub settings: ModeratorSettings,
}

/// M5: the settings of the moderator that the user sets for each room
/// (decision 1 of `docs/design-m5.md`). The role is always
/// `MODERATOR_ROLE`, and the preset always Ask (section 13.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct ModeratorSettings {
    pub provider: ProviderId,
    /// `None`: the default of the CLI.
    pub model: Option<String>,
    /// `None`: the default of the CLI.
    pub effort: Option<Effort>,
    /// The description of the moderator for the other members (issue #428).
    /// Absent in the JSON of an earlier version: empty.
    #[serde(default)]
    pub about: String,
    pub prompt: String,
    /// `None`: the default of the settings (`AgentDefaults.moderator_policy`).
    #[serde(default)]
    pub context_policy: Option<ContextPolicy>,
    /// `None`: 75.
    #[serde(default)]
    pub compact_threshold: Option<u8>,
}

/// One agent of a [`NewRoom`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct NewAgent {
    /// Matches `[a-z0-9-]{1,24}`. Not `all` or `human`.
    pub name: String,
    pub role: String,
    /// The description of the agent for the other members (issue #428).
    /// Absent in the JSON of an earlier version (a template): empty.
    #[serde(default)]
    pub about: String,
    pub provider: ProviderId,
    /// `None`: the default of the CLI.
    pub model: Option<String>,
    /// `None`: the default of the CLI.
    pub effort: Option<Effort>,
    pub prompt: String,
    /// M5: it stays in the type for the specs of earlier versions
    /// ([`NewRoom::upgraded`]). `create_room` and `add_member` refuse `true`
    /// (`docs/design-m5.md`, section 6.3).
    #[serde(default)]
    pub is_moderator: bool,
    /// The agent works in its own git worktree (PRD 8.7).
    #[serde(default)]
    pub worktree: bool,
    // M3 (`docs/design-m3.md`, section 3.5).
    /// The wizard fills it from `AgentDefaults` (section 12).
    #[serde(default = "default_preset")]
    pub permission_preset: PermissionPreset,
    /// `None`: the default of the role ([`ContextPolicy::default_for`]).
    #[serde(default)]
    pub context_policy: Option<ContextPolicy>,
    /// `None`: 75.
    #[serde(default)]
    pub compact_threshold: Option<u8>,
}

/// The input of `add_member` (PRD F2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct NewMember {
    pub agent: NewAgent,
    pub catch_up: CatchUp,
    /// M3: adopt an existing session (PRD F3; `docs/design-m3.md`, section
    /// 9.2).
    #[serde(default)]
    pub adopt: Option<AdoptSession>,
}

/// An existing session that a new member adopts (PRD F3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct AdoptSession {
    pub session_id: SessionId,
    /// The working directory that the user confirmed. The command checks it
    /// against the one of the CLI.
    pub cwd: String,
    /// The user confirmed that the session is closed in the terminal.
    pub terminal_closed: bool,
}

/// One session of the session list (`list_sessions`, `describe_session`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct SessionOption {
    pub id: SessionId,
    /// At most 200 characters.
    pub first_prompt: String,
    pub cwd: String,
    pub last_active: UnixMillis,
}

/// One turn of an agent, with its rows (the view "Agents", PRD 11.5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct TranscriptTurn {
    pub id: TurnId,
    pub trigger: TurnTrigger,
    pub state: TurnState,
    /// The turn input, with no marker.
    pub input: String,
    pub context_tokens: Option<u64>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub started_at: UnixMillis,
    pub ended_at: Option<UnixMillis>,
    pub events: Vec<TranscriptEvent>,
    /// #459 (`docs/design-agent-view.md`, section 4.1): `true` when this
    /// turn is the first turn of its session row.
    #[serde(default)]
    pub session_start: bool,
}

/// The answer of `get_agent`: an agent and its room
/// (`docs/design-agent-view.md`, section 4.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct AgentHeader {
    pub member: MemberView,
    pub room_id: RoomId,
    pub room_name: String,
    pub room_state: RoomState,
}

/// One row of a [`TranscriptTurn`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct TranscriptEvent {
    pub idx: u32,
    pub kind: TurnEventKind,
    /// The payload as JSON text.
    pub payload: String,
    /// #490: `payload` is not the whole stored row: its `summary` (a long
    /// tool result) has only its first part and a mark, and this many bytes
    /// are missing. `read_turn_row` gives the whole row. Absent: the row is
    /// whole.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional, type = "number"))]
    pub cut_bytes: Option<u32>,
}

/// The input of `update_room`. `None`: no change of that part.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct RoomPatch {
    pub brief: Option<String>,
    pub settings: Option<RoomSettings>,
}

/// M5: a gate decision of the moderator (bus tools `allow`, `redirect` and
/// `refuse`) or of the human (`decide_message`) (`docs/design-m5.md`,
/// section 6.3). It replaces the M2 drafts `Route` and `Dismiss`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum DecisionDraft {
    /// Deliver the message to the agents that its sender named.
    Allow,
    /// Deliver the message to other members. `to` holds member names, or
    /// `all`. `reason`: `None` only from the human (decision 12).
    Redirect {
        to: Vec<String>,
        reason: Option<String>,
    },
    /// Deliver the message to no member. `reason`: `None` only from the
    /// human (decision 12).
    Refuse { reason: Option<String> },
}

/// A room template in a list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct TemplateSummary {
    pub id: TemplateId,
    pub name: String,
    pub agent_count: u32,
    pub brief: String,
}

/// A room template: a name and a [`NewRoom`] (PRD 10, note 7).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct RoomTemplate {
    pub id: TemplateId,
    pub name: String,
    pub spec: NewRoom,
}

impl TemplateSummary {
    /// The summary of a template.
    pub fn from_template(template: &RoomTemplate) -> Self {
        Self {
            id: template.id.clone(),
            name: template.name.clone(),
            agent_count: u32::try_from(template.spec.agents.len()).unwrap_or(u32::MAX),
            brief: template.spec.brief.clone(),
        }
    }
}

/// A model of a provider for the agent form (PRD 6.3, 11.6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct ModelOption {
    /// The value for `NewAgent.model`.
    pub id: String,
    pub display_name: String,
    pub is_default: bool,
    /// Empty: the model has no effort setting.
    pub effort_levels: Vec<Effort>,
}

/// M4: the answer of the command `list_models` (`docs/design-m4.md`,
/// sections 3.2 and 5.4). It replaces the M2 answer `Vec<ModelOption>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct ModelOptions {
    pub models: Vec<ModelOption>,
    /// The models come from the catalog of the app, because the model list
    /// of the CLI could not be read (section 5.2). The form shows a note.
    pub from_fallback: bool,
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
    /// M4: an urgent message (PRD F4; `docs/design-m4.md`, section 7). Only
    /// the human sets it (`post_message`). The bus tool `send` has no
    /// argument `urgent` and always sends `false`, and the hub refuses an
    /// urgent draft of an agent.
    #[serde(default)]
    pub urgent: bool,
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
    /// M5: `Some` when the message waits at the gate (`docs/design-m5.md`,
    /// sections 5.1 and 7.1).
    #[serde(default)]
    pub waiting: Option<WaitReason>,
    /// M5: the `seq` of the decision notice of a redirect or a refusal.
    #[serde(default)]
    pub notice_seq: Option<Seq>,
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
    /// #459, issue 5 (b): the supervisor wrote a `plan` row. It has no text.
    /// It seals the live tail of the agent view, as each kind that is not
    /// `Text` does (`docs/design-agent-view.md`, section 4.2).
    Plan,
    /// #490: text of the thinking summary of the model, joined as `Text`.
    /// The supervisor wrote the text of the agent before it as a row
    /// (`docs/design-agent-view.md`, section 4.6).
    Thinking,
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
    /// The text of `Text` and of `Thinking` (deltas joined for at most
    /// 50 ms), and of `Error`.
    pub text: Option<String>,
    /// The tool name of `ToolCall` and `ToolResult`.
    pub tool: Option<String>,
    /// The result of `ToolResult`.
    pub ok: Option<bool>,
    /// The stop reason of `TurnCompleted`.
    pub stop: Option<StopReason>,
    /// #493: `text` is the text of the open part from its start, up to the
    /// last activity before this one. It repeats that text: a reader puts it
    /// in the place of the live text that it has. Only `send_open_part` gives
    /// it (`docs/design-agent-view.md`, section 4.2).
    #[serde(default)]
    pub whole: bool,
    /// #493: with `whole`, the count of the first characters of the part
    /// that are not in `text` (UTF-16 code units, as a string of the UI counts
    /// them). The core sends at most the last [`OPEN_PART_MAX_BYTES`] of a
    /// part. Absent: `text` is the part from its start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional, type = "number"))]
    pub skipped: Option<u32>,
    /// #515: the activity lane of the core was full, and it dropped this
    /// many activity events of the member here. This event takes the place
    /// of the last one of them: it has its kind, its turn and its other
    /// fields, but no `text` and no `whole`. A reader that shows live text
    /// asks for the open part again (`docs/design-agent-view.md`, section
    /// 4.2). Only the event sink sets it. Absent: no event was dropped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional, type = "number"))]
    pub lost: Option<u32>,
}

/// #493: the most bytes of the text of an activity with `whole`. The view
/// keeps at most this many characters of live text (`LIVE_LIMIT`).
pub const OPEN_PART_MAX_BYTES: usize = 256 * 1024;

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
    /// M3: what the driver of the provider can do. The UI hides each
    /// control that it does not support (`docs/design-m3.md`, section 3.5).
    #[serde(default)]
    pub capabilities: CapabilityView,
    // M4 (`docs/design-m4.md`, sections 3.2 and 6.2).
    /// How the discovery found the CLI. `None`: not found.
    #[serde(default)]
    pub source: Option<CliSource>,
    /// The version is one of `testedVersions` of the catalog. `None`: no
    /// version text. `Some(false)` shows a warning and never blocks.
    #[serde(default)]
    pub version_tested: Option<bool>,
    /// The route of the next agent. `None`: not usable.
    #[serde(default)]
    pub route: Option<Route>,
    /// The setting "Use my API key" of decision 1.
    #[serde(default)]
    pub api_key_fallback: bool,
    /// The texts of the provider, from the catalog (section 5).
    #[serde(default)]
    pub texts: ProviderTexts,
    /// Why the user file of the catalog was not used (section 5.3).
    #[serde(default)]
    pub catalog_note: Option<String>,
    /// M5 (proposed, P12): the suggestion of the catalog for the model of a
    /// new moderator (`docs/design-m5.md`, section 14).
    #[serde(default)]
    pub moderator_default: Option<ModeratorDefault>,
}

/// M5 (proposed, P12): the suggestion of the catalog for the model and the
/// effort of a new moderator of one provider: the key `moderatorDefault` of
/// `providers.json` (`docs/design-m5.md`, section 14). It is data. The form
/// uses the model only when the model list of the provider has it, and the
/// effort only when the model has that level.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct ModeratorDefault {
    /// A model ID of the model list of the provider.
    pub model: String,
    /// `None`: no suggestion of an effort.
    #[serde(default)]
    pub effort: Option<Effort>,
}

/// How the discovery found the CLI of a provider (`docs/design-m4.md`,
/// section 3.2): the view of `cli_env::FoundBy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum CliSource {
    /// The variable `AICHATROOMS_CLI_<NAME>`.
    Override,
    /// The setting `cli.path.<provider id>`.
    Setting,
    /// The `PATH` of the login shell.
    Path,
    /// The fallback list of directories.
    Fallback,
}

/// The texts of a provider that the UI shows, from the catalog
/// (`docs/design-m4.md`, sections 3.2 and 5).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct ProviderTexts {
    /// One line for each preset (PRD 6.4, 11.6).
    #[serde(default)]
    pub preset_help: BTreeMap<PermissionPreset, String>,
    /// The note about the settings files of the CLI (decision 10 of
    /// `docs/design-m3.md`).
    #[serde(default)]
    pub settings_note: Option<String>,
    /// The note of an adopted session (decision 11 of `docs/design-m3.md`).
    #[serde(default)]
    pub adopt_note: Option<String>,
    /// The tray note of a command request, when the driver gives none.
    #[serde(default)]
    pub approval_note: Option<String>,
}

/// The facts of the data directory for the settings page, group "Data"
/// (`docs/design-m4.md`, section 3.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct DataInfo {
    pub database_path: String,
    pub log_dir: String,
    pub database_bytes: u64,
    /// The database copies that the updater made, newest first
    /// (`docs/design-updater.md`, section 8.3).
    #[serde(default)]
    pub copies: Vec<DatabaseCopy>,
    /// The text of the error when the copies cannot be listed (for example
    /// a link at `backups/`); then `copies` is empty. The rest of the data
    /// info stays (`docs/design-updater.md`, section 8.3). It holds no path.
    #[serde(default)]
    pub copies_error: Option<String>,
}

/// One database copy (`docs/design-updater.md`, sections 8.2 and 8.3). The
/// version of the binary that made it is its target version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct DatabaseCopy {
    pub target_version: String,
    pub made_at: UnixMillis,
    pub bytes: u64,
    /// The version that last started completely in the copy (the key
    /// `app.lastStartedVersion` in the copy, the base of section 8.3): the
    /// version that opens the copy. `None` when the copy cannot be read, or
    /// when it has no such value (the last complete start was by `v0.1.0`)
    /// (issue #574).
    #[serde(default)]
    pub base_version: Option<String>,
}

/// The format of a room export (`docs/design-m4.md`, section 8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum ExportFormat {
    Markdown,
    Json,
}

/// The answer to a room export: the file that the core wrote.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct ExportReceipt {
    pub path: String,
    pub bytes: u64,
}

/// The answer to `import_template_file` (`docs/design-template-files.md`,
/// section 11): the checked fields of a template file. `room` holds only the
/// fields of `NewRoom` that the file gives, in the JSON form of `NewRoom`,
/// with a relative `repoPath` made absolute. The wizard fills each absent
/// field (section 5).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct TemplateFile {
    /// The name of the file, with no folder.
    pub file_name: String,
    /// The key `templateName` of the file.
    pub template_name: Option<String>,
    #[cfg_attr(test, ts(type = "Record<string, unknown>"))]
    pub room: serde_json::Value,
    /// The `repoPath` of the file is outside the folder of the file
    /// (section 7.1): the note of the wizard names it, and the wizard does
    /// not check it before an action of the user.
    pub repo_path_outside: bool,
}

/// The payload of `room://deleted` (`docs/design-m4.md`, section 3.4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct RoomDeleted {
    pub room_id: RoomId,
}

/// The capabilities of a driver for the UI (PRD 6.1). `drivers` makes it
/// from `Capabilities`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct CapabilityView {
    pub compact: bool,
    /// `false`: compact accepts no keep text.
    pub compact_keep: bool,
    pub set_model_live: bool,
    pub context_usage: bool,
    pub permission_requests: bool,
    pub list_sessions: bool,
    pub interrupt: bool,
    /// M4: `steer` reaches a running turn (`docs/design-m4.md`, section 7.2).
    #[serde(default)]
    pub steer: bool,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::model::{LaunchEnv, MemberErrorKind, MemberStatus};

    fn member() -> Member {
        Member {
            about: String::new(),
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
                process_preset: None,
                state: MemberState::Error,
                error: Some(MemberError {
                    kind: MemberErrorKind::LoginNeeded,
                    message: "log in".into(),
                }),
                route: Some(Route::Subscription),
                hold: None,
                context: None,
                queued: None,
            },
            joined_seq: 0,
            removed_at: None,
            worktree_path: None,
            branch: None,
            catch_up: Default::default(),
            seen: Default::default(),
            context_policy: ContextPolicy::Compact,
            compact_threshold: 75,
            prompt_rev: 0,
            adopt_session: None,
            roster_at: 0,
            replace_count: 0,
        }
    }

    #[test]
    fn member_view_has_the_camel_case_fields_of_the_design() {
        let value = serde_json::to_value(MemberView::from_member(&member(), 2)).unwrap();
        assert_eq!(
            value,
            json!({
                "id": "m1", "roomId": "r1", "name": "impl", "kind": "agent",
                "role": "implementer", "about": "", "provider": "p1", "model": null,
                "effort": "high", "permissionPreset": "full_auto", "state": "error",
                "error": { "kind": "login_needed", "message": "log in" },
                "route": "subscription", "pendingDeliveries": 2, "removed": false,
                "isModerator": false, "hold": null, "cwd": "/repo",
                "worktreePath": null, "branch": null, "joinedSeq": 0,
                "contextPolicy": "compact", "compactThreshold": 75, "context": null,
                "queued": null, "adopted": false, "promptBytes": 1,
                "processPreset": null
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
            full_auto: false,
            id: RoomId::from("r1"),
            name: "n".into(),
            brief: String::new(),
            repo_path: None,
            state: RoomState::Running,
            next_seq: 1,
            created_at: 5,
            base_branch: None,
            settings: Default::default(),
            pause_reason: None,
            quiet: false,
            read_seq: 0,
            turns_used: 0,
            roster_rev: 0,
            brief_rev: 0,
            close_proposal: None,
            moderator_turns: 0,
        };
        let value = serde_json::to_value(RoomSummary::from_room(&room, &[], 3)).unwrap();
        assert_eq!(
            value,
            json!({ "id": "r1", "name": "n", "brief": "", "repoPath": null,
                    "state": "running", "lastSeq": 0, "createdAt": 5,
                    "baseBranch": null,
                    "settings": serde_json::to_value(RoomSettings::default()).unwrap(),
                    "pauseReason": null, "quiet": false, "needsRouting": 3,
                    "readSeq": 0, "closeProposal": null, "hasModerator": false,
                    "needsApproval": 0, "waiting": 0, "moderatorTurns": 0, "turnsUsed": 0,
                    "fullAuto": false, "fullAutoEnding": false })
        );
    }

    #[test]
    fn room_summary_counts_the_active_agents_that_need_an_approval() {
        let room = Room {
            full_auto: false,
            id: RoomId::from("r1"),
            name: "n".into(),
            brief: String::new(),
            repo_path: None,
            state: RoomState::Running,
            next_seq: 1,
            created_at: 5,
            base_branch: None,
            settings: RoomSettings::default(),
            pause_reason: None,
            quiet: false,
            read_seq: 0,
            turns_used: 0,
            roster_rev: 0,
            brief_rev: 0,
            close_proposal: None,
            moderator_turns: 0,
        };
        let mut waiting = member();
        waiting.status = MemberStatus::new(MemberState::NeedsApproval);
        let mut removed = waiting.clone();
        removed.removed_at = Some(3);
        let summary = RoomSummary::from_room(&room, &[member(), waiting, removed], 0);
        assert_eq!(summary.needs_approval, 1);
    }

    #[test]
    fn an_m2_new_agent_reads_as_edit_in_worktree() {
        let agent: NewAgent = serde_json::from_value(json!({
            "name": "a", "role": "r", "provider": "p", "model": null, "effort": null,
            "prompt": ""
        }))
        .unwrap();
        assert_eq!(agent.permission_preset, PermissionPreset::EditWorktree);
        assert_eq!(agent.context_policy, None);
        assert_eq!(agent.compact_threshold, None);
        let member: NewMember = serde_json::from_value(json!({
            "agent": serde_json::to_value(&agent).unwrap(),
            "catchUp": { "kind": "none", "count": 0 }
        }))
        .unwrap();
        assert_eq!(member.adopt, None);
    }

    #[test]
    fn room_summary_has_a_moderator_only_when_one_is_active() {
        let room = Room {
            full_auto: false,
            id: RoomId::from("r1"),
            name: "n".into(),
            brief: String::new(),
            repo_path: None,
            state: RoomState::Running,
            next_seq: 1,
            created_at: 5,
            base_branch: None,
            settings: RoomSettings::default(),
            pause_reason: None,
            quiet: false,
            read_seq: 0,
            turns_used: 0,
            roster_rev: 0,
            brief_rev: 0,
            close_proposal: None,
            moderator_turns: 0,
        };
        let mut moderator = member();
        moderator.is_moderator = true;
        assert!(RoomSummary::from_room(&room, &[member(), moderator.clone()], 0).has_moderator);
        moderator.removed_at = Some(9);
        assert!(!RoomSummary::from_room(&room, &[member(), moderator], 0).has_moderator);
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
                reply_to: Some(3),
                urgent: false
            }
        );
    }

    #[test]
    fn the_m4_view_types_have_the_json_of_the_design() {
        let draft: MessageDraft = serde_json::from_value(json!({
            "to": ["impl"], "body": "b", "kind": null, "replyTo": null, "urgent": true
        }))
        .unwrap();
        assert!(draft.urgent);
        assert_eq!(
            serde_json::to_value(ModelOptions {
                models: Vec::new(),
                from_fallback: true
            })
            .unwrap(),
            json!({ "models": [], "fromFallback": true })
        );
        let texts = ProviderTexts {
            preset_help: [(PermissionPreset::EditWorktree, "e".to_owned())].into(),
            settings_note: Some("s".into()),
            adopt_note: None,
            approval_note: None,
        };
        assert_eq!(
            serde_json::to_value(&texts).unwrap(),
            json!({ "presetHelp": { "edit_worktree": "e" }, "settingsNote": "s",
                    "adoptNote": null, "approvalNote": null })
        );
        assert_eq!(
            serde_json::to_value(CliSource::Setting).unwrap(),
            json!("setting")
        );
        assert_eq!(
            serde_json::to_value(ExportFormat::Markdown).unwrap(),
            json!("markdown")
        );
        assert_eq!(
            serde_json::to_value(RoomDeleted {
                room_id: RoomId::from("r")
            })
            .unwrap(),
            json!({ "roomId": "r" })
        );
    }

    #[test]
    fn an_m3_provider_status_reads_with_the_m4_defaults() {
        let status: ProviderStatus = serde_json::from_value(json!({
            "id": "p", "displayName": "P", "install": { "state": "not_found" },
            "missingFlags": [], "credential": "unknown", "loginCommand": "",
            "probeFailed": false, "usable": false,
            "capabilities": { "compact": true, "compactKeep": false, "setModelLive": false,
                              "contextUsage": false, "permissionRequests": false,
                              "listSessions": false, "interrupt": true }
        }))
        .unwrap();
        assert_eq!(status.source, None);
        assert_eq!(status.version_tested, None);
        assert_eq!(status.route, None);
        assert!(!status.api_key_fallback);
        assert_eq!(status.texts, ProviderTexts::default());
        assert_eq!(status.catalog_note, None);
        assert!(!status.capabilities.steer);
        assert!(status.capabilities.interrupt);
        assert_eq!(status.moderator_default, None);
    }

    fn new_agent(name: &str, is_moderator: bool) -> NewAgent {
        NewAgent {
            about: String::new(),
            name: name.into(),
            role: format!("role of {name}"),
            provider: ProviderId::from("p"),
            model: Some(format!("model-{name}")),
            effort: Some(Effort::Medium),
            prompt: format!("prompt of {name}"),
            is_moderator,
            worktree: true,
            permission_preset: PermissionPreset::FullAuto,
            context_policy: Some(ContextPolicy::Restart),
            compact_threshold: Some(80),
        }
    }

    fn new_room(agents: Vec<NewAgent>, moderator: Option<NewModerator>) -> NewRoom {
        NewRoom {
            full_auto: false,
            name: "n".into(),
            brief: "b".into(),
            repo_path: "/repo".into(),
            base_branch: None,
            settings: RoomSettings::default(),
            agents,
            moderator,
        }
    }

    fn moderator_of(name: &str) -> NewModerator {
        NewModerator {
            name: name.into(),
            settings: ModeratorSettings {
                about: String::new(),
                provider: ProviderId::from("p"),
                model: Some(format!("model-{name}")),
                effort: Some(Effort::Medium),
                prompt: format!("prompt of {name}"),
                context_policy: Some(ContextPolicy::Restart),
                compact_threshold: Some(80),
            },
        }
    }

    #[test]
    fn upgraded_moves_the_marked_agent_to_the_moderator() {
        let spec = new_room(
            vec![
                new_agent("impl", false),
                new_agent("lead", true),
                new_agent("rev", false),
            ],
            None,
        );
        let upgraded = spec.upgraded();
        assert_eq!(upgraded.moderator, Some(moderator_of("lead")));
        let names: Vec<&str> = upgraded.agents.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["impl", "rev"]);
        assert!(upgraded.agents.iter().all(|agent| !agent.is_moderator));
        // The other agents do not change.
        assert_eq!(upgraded.agents[0], new_agent("impl", false));
    }

    #[test]
    fn upgraded_keeps_a_spec_with_no_marked_agent() {
        let spec = new_room(vec![new_agent("impl", false)], None);
        assert_eq!(spec.clone().upgraded(), spec);
    }

    #[test]
    fn upgraded_keeps_an_m5_spec() {
        let spec = new_room(vec![new_agent("impl", false)], Some(moderator_of("mod")));
        assert_eq!(spec.clone().upgraded(), spec);
        // A marked agent next to a moderator stays an agent with no mark.
        let odd = new_room(vec![new_agent("lead", true)], Some(moderator_of("mod")));
        let upgraded = odd.upgraded();
        assert_eq!(upgraded.moderator, Some(moderator_of("mod")));
        assert_eq!(upgraded.agents, vec![new_agent("lead", false)]);
    }

    #[test]
    fn upgraded_takes_the_first_of_two_marked_agents() {
        let spec = new_room(vec![new_agent("one", true), new_agent("two", true)], None);
        let upgraded = spec.upgraded();
        assert_eq!(upgraded.moderator, Some(moderator_of("one")));
        assert_eq!(upgraded.agents, vec![new_agent("two", false)]);
    }

    #[test]
    fn an_m4_spec_reads_with_no_moderator() {
        let spec: NewRoom = serde_json::from_value(json!({
            "name": "n", "brief": "", "repoPath": "/r", "agents": []
        }))
        .unwrap();
        assert_eq!(spec.moderator, None);
        // Issue #500: a template of an earlier version has the switch off.
        assert!(!spec.full_auto);
    }

    /// Issue #500 (`docs/design-m3.md`, section 19.8): a template holds the
    /// switch as `fullAuto`, and the JSON goes back to the same spec.
    #[test]
    fn a_spec_holds_the_room_switch() {
        let mut spec = new_room(vec![new_agent("one", false)], None);
        spec.full_auto = true;
        let value = serde_json::to_value(&spec).unwrap();
        assert_eq!(value["fullAuto"], json!(true));
        let back: NewRoom = serde_json::from_value(value).unwrap();
        assert_eq!(back, spec);
    }

    #[test]
    fn the_m5_view_types_have_the_json_of_the_design() {
        assert_eq!(
            serde_json::to_value(DecisionDraft::Allow).unwrap(),
            json!({ "action": "allow" })
        );
        assert_eq!(
            serde_json::to_value(DecisionDraft::Redirect {
                to: vec!["tester".into()],
                reason: Some("r".into())
            })
            .unwrap(),
            json!({ "action": "redirect", "to": ["tester"], "reason": "r" })
        );
        assert_eq!(
            serde_json::to_value(DecisionDraft::Refuse { reason: None }).unwrap(),
            json!({ "action": "refuse", "reason": null })
        );
        let draft: DecisionDraft =
            serde_json::from_value(json!({ "action": "refuse", "reason": "no" })).unwrap();
        assert_eq!(
            draft,
            DecisionDraft::Refuse {
                reason: Some("no".into())
            }
        );
        // An M4 receipt reads with no wait and no decision notice.
        let receipt: PostReceipt =
            serde_json::from_value(json!({ "seq": 4, "deliveredTo": [], "toHuman": false }))
                .unwrap();
        assert_eq!(receipt.waiting, None);
        assert_eq!(receipt.notice_seq, None);
        let receipt = PostReceipt {
            seq: 4,
            delivered_to: Vec::new(),
            to_human: false,
            waiting: Some(WaitReason::ModeratorUnavailable),
            notice_seq: Some(5),
        };
        assert_eq!(
            serde_json::to_value(&receipt).unwrap(),
            json!({ "seq": 4, "deliveredTo": [], "toHuman": false,
                    "waiting": "moderator_unavailable", "noticeSeq": 5 })
        );
        let moderator = moderator_of("mod");
        assert_eq!(
            serde_json::to_value(&moderator).unwrap(),
            json!({ "name": "mod", "settings": {
                "provider": "p", "model": "model-mod", "effort": "medium",
                "about": "", "prompt": "prompt of mod", "contextPolicy": "restart",
                "compactThreshold": 80 } })
        );
        let default: ModeratorDefault =
            serde_json::from_value(json!({ "model": "m", "effort": "low" })).unwrap();
        assert_eq!(
            default,
            ModeratorDefault {
                model: "m".into(),
                effort: Some(Effort::Low)
            }
        );
    }

    #[test]
    fn an_m4_decision_view_reads_with_no_notice() {
        let view: RoutingDecisionView = serde_json::from_value(json!({
            "decidedBy": "m", "action": "route", "to": ["a"], "note": null, "decidedAt": 3
        }))
        .unwrap();
        assert_eq!(view.notice_seq, None);
        assert_eq!(view.action, DecisionAction::Route);
    }

    #[test]
    fn room_summary_copies_the_m5_counts_of_the_room() {
        let room = Room {
            full_auto: false,
            id: RoomId::from("r1"),
            name: "n".into(),
            brief: String::new(),
            repo_path: None,
            state: RoomState::Running,
            next_seq: 1,
            created_at: 5,
            base_branch: None,
            settings: RoomSettings::default(),
            pause_reason: None,
            quiet: false,
            read_seq: 0,
            turns_used: 9,
            roster_rev: 0,
            brief_rev: 0,
            close_proposal: None,
            moderator_turns: 4,
        };
        let summary = RoomSummary::from_room(&room, &[], 0).with_waiting(2);
        assert_eq!(summary.turns_used, 9);
        assert_eq!(summary.moderator_turns, 4);
        assert_eq!(summary.waiting, 2);
        assert_eq!(MemberView::from_member(&member(), 0).prompt_bytes, 1);
    }
}
