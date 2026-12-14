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
    TemplateId, TurnEventKind, TurnId, TurnState, TurnTrigger, UnixMillis,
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
}

impl RoomSummary {
    /// The summary of a room row. `members` is the roster of the room (a
    /// removed member does not count), and `needs_routing` the count of its
    /// messages in `needs_human` (`Store::needs_human_count`).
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
        }
    }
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
    /// At most one agent of a room is the moderator.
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

/// One turn of the transcript drawer (PRD 11.5), with its rows.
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
}

/// The input of `update_room`. `None`: no change of that part.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct RoomPatch {
    pub brief: Option<String>,
    pub settings: Option<RoomSettings>,
}

/// A routing decision of the moderator (bus tools `route` and `dismiss`) or
/// of the human (`decide_message`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum DecisionDraft {
    /// `to` holds member names, or `all`.
    Route {
        to: Vec<String>,
        note: Option<String>,
    },
    Dismiss {
        reason: String,
    },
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
                "route": "subscription", "pendingDeliveries": 2, "removed": false,
                "isModerator": false, "hold": null, "cwd": "/repo",
                "worktreePath": null, "branch": null, "joinedSeq": 0,
                "contextPolicy": "compact", "compactThreshold": 75, "context": null,
                "queued": null, "adopted": false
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
            base_branch: None,
            settings: Default::default(),
            pause_reason: None,
            quiet: false,
            read_seq: 0,
            turns_used: 0,
            roster_rev: 0,
            brief_rev: 0,
            close_proposal: None,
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
                    "needsApproval": 0 })
        );
    }

    #[test]
    fn room_summary_counts_the_active_agents_that_need_an_approval() {
        let room = Room {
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
    }
}
