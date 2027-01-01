//! The hub: rooms, members, the message log, routing, deliveries and guardrails
//! (PRD 7; `docs/design.md`, section 4.1).
//!
//! One task owns all hub mutations. Other code sends [`HubCommand`] values to
//! it through one channel, with [`HubHandle`]. No other code writes messages,
//! deliveries or routing rows. The hub waits only for the store. It signals
//! the supervisor through [`SupervisorLink`], which never blocks.
//!
//! This file is the contract (`docs/design.md`, section 4.1;
//! `docs/design-m2.md`, section 5). `actor.rs` holds the loop, the dispatch
//! and the post and claim flows. The M2 parts each have one file:
//! `lifecycle.rs`, `moderation.rs`, `guardrails.rs` and `batch.rs`, with the
//! hooks of `docs/design-m2.md`, section 5.2. `members.rs` holds the M3
//! commands (`docs/design-m3.md`, section 11) and the M4 commands
//! `ClaimUrgent` and `DeleteRoom` (`docs/design-m4.md`, sections 7.4 and
//! 8.3). `control.rs` holds `ModeratorControl`, the control tools of the
//! moderator (#459, `docs/design-agent-view.md`, section 6.3). `hold.rs`
//! holds `SetUpdateHold`, the hold on new work of the updater
//! (`docs/design-updater.md`, section 7.1). The hub never
//! waits for the supervisor (section 8.3). Provider names stay out of this
//! module.

use std::fmt;

use tokio::sync::{mpsc, oneshot};

use crate::model::{
    AgentSettings, ContextRequest, ContextRevs, ContextTrigger, ControlKind, ControlStatus,
    DecisionDraft, Hold, InputId, MAX_CONTROLS_PER_AGENT_HOUR, MAX_CONTROLS_PER_ROOM_HOUR,
    MemberId, MemberKind, MemberState, MemberStatus, MemberView, MessageDraft, MessageKind,
    NewMember, NewModerator, NewRoom, PermissionPreset, PostReceipt, RoomAction, RoomEvent,
    RoomEventKind, RoomId, RoomPatch, RoomSnapshot, RoomState, RoomSummary, RoutingState, Seq,
    StopBy, TurnId, WorkingMember,
};
use crate::store::{DeletedRoom, InputOutcome, StoreError};

pub mod actor;
pub mod batch;
pub mod control;
pub mod guardrails;
mod hold;
pub mod lifecycle;
pub mod members;
pub mod moderation;
pub mod routing;
pub mod validate;

pub use actor::{HubOptions, HubStart, spawn_hub, spawn_hub_with, spawn_hub_with_start};

/// The capacity of the command channel of the hub.
pub const HUB_CHANNEL_CAPACITY: usize = 256;

/// The reply channel of one command.
pub type Reply<T> = oneshot::Sender<Result<T, HubError>>;

/// A command to the hub task.
#[derive(Debug)]
pub enum HubCommand {
    CreateRoom {
        spec: NewRoom,
        reply: Reply<RoomSnapshot>,
    },
    Post {
        origin: PostOrigin,
        draft: MessageDraft,
        reply: Reply<PostReceipt>,
    },
    ClaimDeliveries {
        member: MemberId,
        input: InputId,
        reply: Reply<Claim>,
    },
    FinishInputs {
        member: MemberId,
        inputs: Vec<InputId>,
        turn: Option<TurnId>,
        outcome: InputOutcome,
        reply: Reply<()>,
    },
    SetMemberStatus {
        member: MemberId,
        status: MemberStatus,
        reply: Reply<()>,
    },
    Shutdown {
        reply: oneshot::Sender<()>,
    },
    // M2 (`docs/design-m2.md`, section 5.2).
    UpdateRoom {
        room: RoomId,
        patch: RoomPatch,
        reply: Reply<RoomSummary>,
    },
    SetRoomState {
        room: RoomId,
        action: RoomAction,
        reply: Reply<RoomSummary>,
    },
    /// Issue #500 (`docs/design-m3.md`, section 19.3): the room switch
    /// "Full auto for every agent". `expected` is the value that the form
    /// of the caller loaded.
    SetRoomFullAuto {
        room: RoomId,
        on: bool,
        expected: bool,
        reply: Reply<RoomSummary>,
    },
    AddMember {
        room: RoomId,
        member: NewMember,
        reply: Reply<MemberView>,
    },
    RemoveMember {
        member: MemberId,
        reply: Reply<()>,
    },
    /// A gate decision (`docs/design-m5.md`, section 5.3): `allow`,
    /// `redirect` or `refuse`, from the bus (the moderator) or the UI (the
    /// human).
    Decide {
        origin: PostOrigin,
        room: RoomId,
        seq: Seq,
        decision: DecisionDraft,
        reply: Reply<PostReceipt>,
    },
    /// The human delivers a `capped` message at depth 0.
    Continue {
        room: RoomId,
        seq: Seq,
        reply: Reply<PostReceipt>,
    },
    /// `close_room` of the moderator.
    ProposeClose {
        member: MemberId,
        summary: String,
        reply: Reply<PostReceipt>,
    },
    AnswerClose {
        room: RoomId,
        accept: bool,
        reply: Reply<RoomSummary>,
    },
    MarkRead {
        room: RoomId,
        seq: Seq,
        reply: Reply<()>,
    },
    // M3 (`docs/design-m3.md`, section 11.1).
    /// Edit of a running agent (section 10.1). Phone issue 1.3
    /// (`docs/design-phone.md`, section 11.2): `expected_preset` is the
    /// preset that the form of the caller loaded.
    EditMember {
        member: MemberId,
        settings: AgentSettings,
        expected_preset: PermissionPreset,
        reply: Reply<MemberView>,
    },
    /// `seen` := the smaller value of `seen` and `card` (section 8.5).
    ResetSeen {
        member: MemberId,
        card: ContextRevs,
        reply: Reply<()>,
    },
    /// A room event of the supervisor for the member itself (section 11.2).
    MemberEvent {
        member: MemberId,
        kind: RoomEventKind,
        reply: Reply<RoomEvent>,
    },
    /// Writes `after_tokens` of the last compaction of the member.
    MeasureCompaction {
        member: MemberId,
        after: u64,
        reply: Reply<()>,
    },
    // M4 (`docs/design-m4.md`, sections 7.4 and 8.3): `members.rs`.
    /// The urgent claim of a steer: only the `pending` urgent deliveries of
    /// the member, as one batch with `items` only.
    ClaimUrgent {
        member: MemberId,
        input: InputId,
        reply: Reply<Claim>,
    },
    /// Deletes a closed room and each of its rows. The hub does not call the
    /// supervisor: the command calls `SupervisorHandle::forget_room` first.
    DeleteRoom {
        room: RoomId,
        reply: Reply<DeletedRoom>,
    },
    // M5 (`docs/design-m5.md`, section 9.1): `members.rs`.
    /// Adds the moderator of a room that has none, or replaces the settings
    /// of the moderator (section 13.4).
    SetModerator {
        room: RoomId,
        moderator: NewModerator,
        reply: Reply<MemberView>,
    },
    /// Issue 3.1 (section 13.6): the upgrade of the room of a moderator,
    /// before its actor launches a session. The actor of a moderator sends
    /// it, also at each Retry, so that a failed
    /// upgrade runs again and the session of an earlier version never
    /// resumes. `Ok` when nothing is to do.
    UpgradeRoomOf {
        member: MemberId,
        reply: Reply<()>,
    },
    /// M5 (section 13.6, "When"): one round trip. The hub answers it after
    /// the steps of its start (the upgrade of each room, the deadlines), so
    /// `Core::start_with` starts the manager of the supervisor after them.
    Ready {
        reply: Reply<()>,
    },
    // #459 (`docs/design-agent-view.md`, sections 6.3 and 7): `control.rs`.
    /// A control tool of the moderator (`stop_turn`, `compact`, `restart`)
    /// on the agent named `target`. `caller` is the member of the token.
    ModeratorControl {
        caller: MemberId,
        target: String,
        action: ControlAction,
        reply: Reply<ControlReceipt>,
    },
    // The updater (`docs/design-updater.md`, section 7.1): `hold.rs`.
    /// Turns the hold on new work on or off. The flag is in memory only, so
    /// a restart of the app always starts with no hold. The answer is each
    /// active agent, also the moderator, that still works: an `in_turn`
    /// delivery, or the state `starting`, `running`, `needs_approval` or
    /// `compacting`. A second `on` or a second `off` changes nothing and
    /// gives the list again. The change from on to off wakes each active
    /// agent of each room that is not closed.
    SetUpdateHold {
        on: bool,
        reply: Reply<Vec<WorkingMember>>,
    },
}

/// #459 (`docs/design-agent-view.md`, section 7): the action of a control
/// tool of the moderator. `Debug` never prints the keep text: it is text of
/// the moderator (the redaction rule of `docs/design.md`, section 4.2).
#[derive(Clone, PartialEq, Eq)]
pub enum ControlAction {
    StopTurn,
    Compact { keep: Option<String> },
    Restart,
}

impl ControlAction {
    /// The kind of the action, for the room event and the tool result.
    pub fn kind(&self) -> ControlKind {
        match self {
            Self::StopTurn => ControlKind::StopTurn,
            Self::Compact { .. } => ControlKind::Compact,
            Self::Restart => ControlKind::Restart,
        }
    }
}

impl fmt::Debug for ControlAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::StopTurn => f.write_str("StopTurn"),
            Self::Compact { keep } => f
                .debug_struct("Compact")
                .field("keep", &keep.as_ref().map(String::len))
                .finish(),
            Self::Restart => f.write_str("Restart"),
        }
    }
}

/// #459 (section 7): the answer of the hub to a control tool. `member` is
/// the name of the member row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlReceipt {
    pub member: String,
    pub action: ControlKind,
    pub status: ControlStatus,
}

/// The parts of the context that one claimed input carried
/// (`docs/design-m3.md`, section 8.5). `finish_revs` raises `seen` only for
/// the parts that are `Some`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PartialRevs {
    pub roster: Option<u32>,
    pub brief: Option<u32>,
    pub prompt: Option<u32>,
}

/// The answer to a claim (`docs/design-m2.md`, section 5.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Claim {
    /// The claimed deliveries, as one turn input.
    Batch(TurnBatch),
    /// Nothing to claim, or the room is closed, or the member is removed.
    Nothing,
    /// A guardrail or a pause holds the deliveries of the member.
    Held(Hold),
}

impl Claim {
    /// `true` for [`Claim::Batch`].
    pub fn is_batch(&self) -> bool {
        matches!(self, Self::Batch(_))
    }

    /// The batch of [`Claim::Batch`], else `None`.
    pub fn into_batch(self) -> Option<TurnBatch> {
        match self {
            Self::Batch(batch) => Some(batch),
            Self::Nothing | Self::Held(_) => None,
        }
    }
}

/// Who sends. The bus derives `Member` from the token. The UI command gives
/// `Human`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PostOrigin {
    Human { room: RoomId },
    Member(MemberId),
}

/// What the supervisor needs to write one turn input (PRD 7.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnBatch {
    pub room_name: String,
    pub recipient_name: String,
    /// In `seq` order.
    pub items: Vec<TurnItem>,
    /// `Some` only when the roster changed since the last turn of the
    /// recipient (`roster_rev > seen.roster`, `docs/design-m2.md`, section
    /// 7.1).
    pub roster: Option<Vec<RosterEntry>>,
    /// `Some` only when the brief changed since the last turn of the
    /// recipient (`brief_rev > seen.brief`).
    pub brief: Option<String>,
    /// The count of items that need routing, for the first line.
    pub needs_routing: u32,
    /// M3: `Some` only when the role or the prompt of the recipient changed
    /// since its last turn (`prompt_rev > seen.prompt`, `docs/design-m3.md`,
    /// section 11.4).
    pub you: Option<SelfUpdate>,
}

/// The `[you]` block of a turn input: the new role and prompt of the
/// recipient (`docs/design-m3.md`, section 11.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelfUpdate {
    pub role: String,
    pub prompt: String,
}

/// One message of a [`TurnBatch`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnItem {
    pub seq: Seq,
    pub from_name: String,
    pub from_kind: MemberKind,
    pub kind: MessageKind,
    pub reply_to: Option<Seq>,
    pub body: String,
    /// The routing label of the header (`docs/design-m2.md`, section 7.2).
    pub routing: ItemRouting,
}

/// The routing label of one message of a turn input.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ItemRouting {
    /// No label.
    #[default]
    Plain,
    /// M5 (`docs/design-m5.md`, section 6.4): a gate delivery to the
    /// moderator. It replaces `NeedsRouting { again }` of M2. `again`: the
    /// second time. `to`: the named members of the message, in the order of
    /// `messages.to_json`, `depth`: its depth, `cut`: `Some` when the body
    /// of the item is cut to `GATE_PREVIEW_BYTES` (section 11.3). The body
    /// of the item is then the shown part.
    Waits {
        again: bool,
        to: Vec<Addressee>,
        depth: u32,
        cut: Option<Cut>,
    },
    /// The moderator routed the message to the recipient.
    RoutedBy { name: String, note: Option<String> },
}

/// M5 (`docs/design-m5.md`, section 6.4): one named member of a gate item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Addressee {
    pub name: String,
    pub kind: MemberKind,
    /// The member is the reader of the turn input.
    pub you: bool,
    /// The member is removed from the room (` (removed)`, section 11.3).
    pub removed: bool,
}

/// M5 (`docs/design-m5.md`, section 6.4): the cut of the body of a gate
/// item, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cut {
    pub shown: usize,
    pub total: usize,
}

/// One member of the roster line of a turn input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RosterEntry {
    pub name: String,
    pub role: String,
    pub kind: MemberKind,
    pub is_moderator: bool,
    /// Issue #428 (`docs/design-m5.md`, sections 11.3 and 12.3): `Some`
    /// when the entry of this member is new for the reader of the input:
    /// the member is another active agent with `roster_at > seen.roster`
    /// of the reader (its join, a new role, a new description, a new
    /// prompt, or a replace of the moderator). The text is the
    /// description of the member, empty when it has none. Always `None` in
    /// a catch-up.
    pub about: Option<String>,
    /// M5 (`docs/design-m5.md`, sections 6.4 and 12.3): the prompt of a
    /// member whose entry is new for the reader (`about` is `Some`), only
    /// when the reader is the moderator (issue #428: an ordinary agent gets
    /// no prompt of another member in its turn input). Always `None` in a
    /// catch-up.
    pub prompt: Option<String>,
}

/// The link from the hub to the supervisor. Each method returns at once.
pub trait SupervisorLink: Send + Sync {
    /// A new agent member exists in a room that is not closed. Also each
    /// agent of a reopened room.
    fn member_added(&self, member: MemberId);
    /// The member can have pending deliveries.
    fn wake(&self, member: MemberId);
    /// Stop the actor of the member. `end_session`: the member is removed,
    /// so its session row ends. A closed room keeps its session rows for the
    /// reopen.
    fn stop_member(&self, member: MemberId, end_session: bool);
    /// M3: the settings of an agent changed (`docs/design-m3.md`, section
    /// 10.1). The default does nothing: a test link that does not need it
    /// leaves it out.
    fn member_edited(&self, member: MemberId) {
        let _ = member;
    }
    /// M3: a compaction or a restart for an agent (section 11.3). The
    /// default does nothing, as [`Self::member_edited`].
    fn context_request(&self, member: MemberId, request: ContextRequest, trigger: ContextTrigger) {
        let _ = (member, request, trigger);
    }
    /// M4: an urgent message for the member is committed
    /// (`docs/design-m4.md`, section 7.4). The hub calls it after the `wake`
    /// of the same member. The default does nothing, as
    /// [`Self::member_edited`].
    fn urgent(&self, member: MemberId) {
        let _ = member;
    }
    /// M5 (`docs/design-m5.md`, sections 9.1 and 10.2): the moderator row
    /// changed its provider or its settings by a replace: revoke its bus
    /// token, stop its actor, and start a new actor, which ends the old
    /// session row and opens a new session with the launch settings of now.
    /// Returns at once. The default does nothing, as
    /// [`Self::member_edited`].
    fn member_replaced(&self, member: MemberId) {
        let _ = member;
    }
    /// #459 (`docs/design-agent-view.md`, section 6.3): stop the running
    /// turn of the member. Never waits. The default does nothing, as
    /// [`Self::member_edited`].
    fn stop_turn(&self, member: MemberId, by: StopBy) {
        let _ = (member, by);
    }
}

/// An error of a hub command. The `Display` text is the text that an agent
/// gets as a tool error (`docs/design.md`, section 5.3): short, and it tells
/// the agent what to do.
#[derive(Debug, thiserror::Error)]
pub enum HubError {
    /// Routing rule 1 (PRD 7.2).
    #[error("the room is closed; do not send more messages")]
    RoomClosed,
    /// A name in `to` is not a member of the room. `members` lists the names
    /// of the members.
    #[error("unknown member \"{name}\"; members are: {}", members.join(", "))]
    UnknownMember { name: String, members: Vec<String> },
    #[error("the body is empty")]
    EmptyBody,
    #[error(
        "the body has {bytes} bytes; the limit is {limit}. Put the content in a file and send the path"
    )]
    BodyTooLarge { bytes: usize, limit: usize },
    #[error("only the human and the moderator can send to all; name the members")]
    AllNotAllowed,
    #[error("reply_to {0} is not a message of this room")]
    UnknownReplyTo(Seq),
    /// The arguments do not match the schema of the tool.
    #[error("invalid arguments: {0}")]
    InvalidArguments(String),
    /// The human sent a message with an empty `to` (`docs/design.md`,
    /// section 4.1, step 2).
    #[error("name at least one recipient")]
    NoRecipient,
    /// An agent or the human sent the kind `system`. Only the app makes it
    /// (PRD 9).
    #[error("only the app can send the kind {0}")]
    KindNotAllowed(MessageKind),
    /// A `NewRoom` that is not valid. The text tells what to correct.
    #[error("{0}")]
    InvalidRoom(String),
    /// No room has this ID.
    #[error("unknown room {0}")]
    RoomNotFound(RoomId),
    /// No member has this ID.
    #[error("unknown member id {0}")]
    MemberNotFound(MemberId),
    /// The store failed. The message is not committed, and `seq` does not
    /// move.
    #[error("the room cannot store the message now; try one more time")]
    Store(#[from] StoreError),
    /// The hub task stopped.
    #[error("the room cannot store the message now; try one more time")]
    Stopped,
    // M2 (`docs/design-m2.md`, section 5.11).
    /// The duplicate send guardrail (PRD 7.5).
    #[error("you sent the same message to the same members {seconds} s ago; do not send it again")]
    DuplicateSend { seconds: u64 },
    /// M5: the text of `docs/design-m5.md`, section 9.4.
    #[error("only the moderator can decide a message")]
    NotModerator,
    /// The message is not `needs_routing` or `needs_human`, and has no
    /// decision. M5: the text of `docs/design-m5.md`, section 9.4.
    #[error("message #{seq} does not wait for a decision (it is {state})")]
    NotUndecided { seq: Seq, state: RoutingState },
    /// `by` is the name of the member that decided.
    #[error("message #{seq} is already decided by \"{by}\"")]
    AlreadyDecided { seq: Seq, by: String },
    #[error("name at least one member other than you and the sender")]
    NoRouteTarget,
    #[error("#{0} is not a message of this room")]
    UnknownSeq(Seq),
    #[error("the note has more than {limit} characters")]
    NoteTooLong { limit: usize },
    #[error("a close proposal is open (#{0}); wait for the human")]
    CloseProposalOpen(Seq),
    #[error("the room is {state}; this action is not possible now")]
    InvalidRoomState { state: RoomState },
    #[error("the turn budget of {budget} turns is used; raise it in the room settings")]
    TurnBudgetReached { budget: u32 },
    /// A room setting out of its range. The text names the field and its
    /// range.
    #[error("{0}")]
    InvalidSettings(String),
    /// The step is not written yet: the stubs of the M2 contracts (#213)
    /// and of the M3 contracts (#270). The variant is permanent, as
    /// `StoreError::NotImplemented`.
    #[error("the hub step {0} is not implemented")]
    NotImplemented(&'static str),
    // M3 (`docs/design-m3.md`, section 9.2).
    /// A second adopt of one vendor session (section 9.2).
    #[error("the app already uses this session; choose another session")]
    SessionInUse,
    // M5 (`docs/design-m5.md`, section 9.4).
    /// A room has exactly one moderator: a create needs one, and the
    /// moderator is replaced, never removed.
    #[error(
        "a room needs a moderator; choose one when you create the room, and replace it to change it"
    )]
    ModeratorRequired,
    /// `allow` of a message whose named agents are gone, or that names
    /// nobody.
    #[error("message #{seq} names no agent that can get it; use redirect or refuse")]
    NothingToAllow { seq: Seq },
    /// The order rule (decision P5).
    #[error(
        "decide message #{earlier} first: it is an earlier message of the same sender that waits"
    )]
    DecideEarlierFirst { seq: Seq, earlier: Seq },
    /// The moderator gave no reason for `redirect` or `refuse`.
    #[error("give the reason in one or two short sentences; the sender gets it")]
    ReasonRequired,
    /// The waiting limit of an agent (section 16).
    #[error("{limit} of your messages wait for a decision; send no more until they are decided")]
    WaitingLimit { limit: u32 },
    /// The refused resend (section 5.1).
    #[error("this message was refused as #{seq}; do not send it again")]
    RefusedBefore { seq: Seq },
    /// The prompt limit of a room (section 12.2).
    #[error(
        "the prompts of the room have {bytes} bytes; the limit is {limit}. The moderator reads each prompt: make a prompt shorter"
    )]
    RosterTooLarge { bytes: usize, limit: usize },
    /// A bus call of a session that was replaced (section 10.2).
    #[error("this session was replaced; end your turn")]
    SessionReplaced,
    // #459 (`docs/design-agent-view.md`, section 7).
    /// `stop_turn` of the moderator on itself.
    #[error("you cannot stop your own turn; end your turn instead")]
    ControlSelf,
    /// The target of a control tool is in `error` or `stopped`.
    #[error("\"{name}\" is {state} now; ask the human to retry it")]
    ControlUnavailable { name: String, state: MemberState },
    /// The guardrail of one agent (section 6.6).
    #[error(
        "you used {MAX_CONTROLS_PER_AGENT_HOUR} control actions on \"{name}\" in the last hour; ask the human"
    )]
    ControlLimit { name: String },
    /// The guardrail of the room (section 6.6).
    #[error(
        "you used {MAX_CONTROLS_PER_ROOM_HOUR} control actions in this room in the last hour; ask the human"
    )]
    RoomControlLimit,
    // Issue #500 (`docs/design-m3.md`, section 19.3; `docs/design-phone.md`,
    // section 11.2).
    /// The stored value differs from the value that the form of the caller
    /// loaded. The hub wrote nothing. The command gives the error kind
    /// `conflict`.
    #[error("This changed in the meantime. Look at the new values and try again.")]
    Changed,
    // The updater (`docs/design-updater.md`, section 7.1).
    /// The hold on new work is on: the app installs an update and starts
    /// again. The hub refuses Start room (`CreateRoom`), Resume and Reopen,
    /// Add agent and the moderator tools `compact` and `restart`. The
    /// commands of section 7.1 that read `UpdateHold` give the same text.
    #[error("{UPDATE_HOLD_TEXT}")]
    AppUpdating,
}

/// The updater (`docs/design-updater.md`, section 7.1): the text of each
/// refusal of the hold on new work, for the UI and for a tool error.
pub const UPDATE_HOLD_TEXT: &str = "The app is about to update. Try again after the restart.";

/// The handle of the hub task. Clones send to the same task.
#[derive(Debug, Clone)]
pub struct HubHandle {
    tx: mpsc::Sender<HubCommand>,
}

impl HubHandle {
    /// A handle and the receiver of its commands. `spawn_hub` uses it. A test
    /// can answer the commands by hand.
    pub fn channel(capacity: usize) -> (Self, mpsc::Receiver<HubCommand>) {
        let (tx, rx) = mpsc::channel(capacity);
        (Self { tx }, rx)
    }

    /// Sends a command and waits for its reply. A closed channel is
    /// [`HubError::Stopped`].
    async fn request<T>(
        &self,
        command: impl FnOnce(Reply<T>) -> HubCommand,
    ) -> Result<T, HubError> {
        let (reply, answer) = oneshot::channel();
        self.tx
            .send(command(reply))
            .await
            .map_err(|_| HubError::Stopped)?;
        answer.await.map_err(|_| HubError::Stopped)?
    }

    /// Creates a room in the state `running`, with the human and the agents.
    ///
    /// # Errors
    ///
    /// Returns a [`HubError`].
    pub async fn create_room(&self, spec: NewRoom) -> Result<RoomSnapshot, HubError> {
        self.request(|reply| HubCommand::CreateRoom { spec, reply })
            .await
    }

    /// Checks, routes and commits a message, then wakes its recipients.
    ///
    /// # Errors
    ///
    /// Returns a [`HubError`]. Then no message is committed.
    pub async fn post(
        &self,
        origin: PostOrigin,
        draft: MessageDraft,
    ) -> Result<PostReceipt, HubError> {
        self.request(|reply| HubCommand::Post {
            origin,
            draft,
            reply,
        })
        .await
    }

    /// Sets each `pending` delivery of the member to `in_turn` with this
    /// input. [`Claim::Nothing`] when nothing is pending or the room is
    /// closed, [`Claim::Held`] when a guardrail or a pause holds them.
    ///
    /// # Errors
    ///
    /// Returns a [`HubError`].
    pub async fn claim_deliveries(
        &self,
        member: MemberId,
        input: InputId,
    ) -> Result<Claim, HubError> {
        self.request(|reply| HubCommand::ClaimDeliveries {
            member,
            input,
            reply,
        })
        .await
    }

    /// Maps the end of a turn to the states of its deliveries.
    ///
    /// # Errors
    ///
    /// Returns a [`HubError`].
    pub async fn finish_inputs(
        &self,
        member: MemberId,
        inputs: Vec<InputId>,
        turn: Option<TurnId>,
        outcome: InputOutcome,
    ) -> Result<(), HubError> {
        self.request(|reply| HubCommand::FinishInputs {
            member,
            inputs,
            turn,
            outcome,
            reply,
        })
        .await
    }

    /// Writes the status of a member and sends it to the UI.
    ///
    /// # Errors
    ///
    /// Returns a [`HubError`].
    pub async fn set_member_status(
        &self,
        member: MemberId,
        status: MemberStatus,
    ) -> Result<(), HubError> {
        self.request(|reply| HubCommand::SetMemberStatus {
            member,
            status,
            reply,
        })
        .await
    }

    /// Changes the brief or the settings of a room.
    ///
    /// # Errors
    ///
    /// Returns a [`HubError`].
    pub async fn update_room(
        &self,
        room: RoomId,
        patch: RoomPatch,
    ) -> Result<RoomSummary, HubError> {
        self.request(|reply| HubCommand::UpdateRoom { room, patch, reply })
            .await
    }

    /// Issue #500 (`docs/design-m3.md`, section 19.3): turns the room switch
    /// "Full auto for every agent" on or off. `expected` is the value that
    /// the form of the caller loaded.
    ///
    /// # Errors
    ///
    /// Returns a [`HubError`]: [`HubError::Changed`] when the stored value
    /// is not `expected`.
    pub async fn set_room_full_auto(
        &self,
        room: RoomId,
        on: bool,
        expected: bool,
    ) -> Result<RoomSummary, HubError> {
        self.request(|reply| HubCommand::SetRoomFullAuto {
            room,
            on,
            expected,
            reply,
        })
        .await
    }

    /// Pauses, resumes, closes or reopens a room.
    ///
    /// # Errors
    ///
    /// Returns a [`HubError`].
    pub async fn set_room_state(
        &self,
        room: RoomId,
        action: RoomAction,
    ) -> Result<RoomSummary, HubError> {
        self.request(|reply| HubCommand::SetRoomState {
            room,
            action,
            reply,
        })
        .await
    }

    /// Adds an agent to a room that is not closed.
    ///
    /// # Errors
    ///
    /// Returns a [`HubError`].
    pub async fn add_member(
        &self,
        room: RoomId,
        member: NewMember,
    ) -> Result<MemberView, HubError> {
        self.request(|reply| HubCommand::AddMember {
            room,
            member,
            reply,
        })
        .await
    }

    /// Removes an agent from its room.
    ///
    /// # Errors
    ///
    /// Returns a [`HubError`].
    pub async fn remove_member(&self, member: MemberId) -> Result<(), HubError> {
        self.request(|reply| HubCommand::RemoveMember { member, reply })
            .await
    }

    /// Routes or dismisses a message that needs routing.
    ///
    /// # Errors
    ///
    /// Returns a [`HubError`].
    pub async fn decide(
        &self,
        origin: PostOrigin,
        room: RoomId,
        seq: Seq,
        decision: DecisionDraft,
    ) -> Result<PostReceipt, HubError> {
        self.request(|reply| HubCommand::Decide {
            origin,
            room,
            seq,
            decision,
            reply,
        })
        .await
    }

    /// Delivers a `capped` message at depth 0 (the command `Continue`; the
    /// name `continue` is a keyword of Rust).
    ///
    /// # Errors
    ///
    /// Returns a [`HubError`].
    pub async fn continue_message(&self, room: RoomId, seq: Seq) -> Result<PostReceipt, HubError> {
        self.request(|reply| HubCommand::Continue { room, seq, reply })
            .await
    }

    /// Posts the close proposal of the moderator.
    ///
    /// # Errors
    ///
    /// Returns a [`HubError`].
    pub async fn propose_close(
        &self,
        member: MemberId,
        summary: String,
    ) -> Result<PostReceipt, HubError> {
        self.request(|reply| HubCommand::ProposeClose {
            member,
            summary,
            reply,
        })
        .await
    }

    /// Accepts or declines the open close proposal of a room.
    ///
    /// # Errors
    ///
    /// Returns a [`HubError`].
    pub async fn answer_close(&self, room: RoomId, accept: bool) -> Result<RoomSummary, HubError> {
        self.request(|reply| HubCommand::AnswerClose {
            room,
            accept,
            reply,
        })
        .await
    }

    /// Moves the read `seq` of the human forward.
    ///
    /// # Errors
    ///
    /// Returns a [`HubError`].
    pub async fn mark_read(&self, room: RoomId, seq: Seq) -> Result<(), HubError> {
        self.request(|reply| HubCommand::MarkRead { room, seq, reply })
            .await
    }

    /// Replaces the settings of an active agent (`docs/design-m3.md`,
    /// section 10.1). `expected_preset` is the preset that the form of the
    /// caller loaded (phone issue 1.3; `docs/design-phone.md`, section
    /// 11.2).
    ///
    /// # Errors
    ///
    /// Returns a [`HubError`]: [`HubError::Changed`] when the stored preset
    /// of the agent is not `expected_preset`. The hub then wrote nothing.
    pub async fn edit_member(
        &self,
        member: MemberId,
        settings: AgentSettings,
        expected_preset: PermissionPreset,
    ) -> Result<MemberView, HubError> {
        self.request(|reply| HubCommand::EditMember {
            member,
            settings,
            expected_preset,
            reply,
        })
        .await
    }

    /// Resets `seen` of a member to the revisions of its card (section 8.5).
    ///
    /// # Errors
    ///
    /// Returns a [`HubError`].
    pub async fn reset_seen(&self, member: MemberId, card: ContextRevs) -> Result<(), HubError> {
        self.request(|reply| HubCommand::ResetSeen {
            member,
            card,
            reply,
        })
        .await
    }

    /// Appends a room event of the supervisor (section 11.2).
    ///
    /// # Errors
    ///
    /// Returns a [`HubError`].
    pub async fn member_event(
        &self,
        member: MemberId,
        kind: RoomEventKind,
    ) -> Result<RoomEvent, HubError> {
        self.request(|reply| HubCommand::MemberEvent {
            member,
            kind,
            reply,
        })
        .await
    }

    /// Writes `after_tokens` of the last compaction of a member (section
    /// 11.2).
    ///
    /// # Errors
    ///
    /// Returns a [`HubError`].
    pub async fn measure_compaction(&self, member: MemberId, after: u64) -> Result<(), HubError> {
        self.request(|reply| HubCommand::MeasureCompaction {
            member,
            after,
            reply,
        })
        .await
    }

    /// M4: the urgent claim of a steer (`docs/design-m4.md`, section 7.4).
    /// Only the `pending` urgent deliveries of the member, as one batch with
    /// `items` only. [`Claim::Nothing`] when none waits, the room is paused or
    /// closed, or the member is removed.
    ///
    /// # Errors
    ///
    /// Returns a [`HubError`].
    pub async fn claim_urgent(&self, member: MemberId, input: InputId) -> Result<Claim, HubError> {
        self.request(|reply| HubCommand::ClaimUrgent {
            member,
            input,
            reply,
        })
        .await
    }

    /// M4: deletes a closed room and each of its rows (section 8.3). Call
    /// `SupervisorHandle::forget_room` first: the hub does not wait for the
    /// supervisor.
    ///
    /// # Errors
    ///
    /// Returns a [`HubError`]: `InvalidRoomState` for a room that is not
    /// closed.
    pub async fn delete_room(&self, room: RoomId) -> Result<DeletedRoom, HubError> {
        self.request(|reply| HubCommand::DeleteRoom { room, reply })
            .await
    }

    /// M5 (`docs/design-m5.md`, section 13.4): adds the moderator of a room
    /// that has none, or replaces the settings of the moderator.
    ///
    /// # Errors
    ///
    /// Returns a [`HubError`]: the checks of `hub::validate`
    /// (`check_set_moderator`), `InvalidRoomState` for a closed room, or a
    /// store error.
    pub async fn set_moderator(
        &self,
        room: RoomId,
        moderator: NewModerator,
    ) -> Result<MemberView, HubError> {
        self.request(|reply| HubCommand::SetModerator {
            room,
            moderator,
            reply,
        })
        .await
    }

    /// Issue 3.1 (`docs/design-m5.md`, section 13.6): the upgrade of the
    /// room of `member` (`HubCommand::UpgradeRoomOf`). The actor of a
    /// moderator calls it before it launches a session.
    ///
    /// # Errors
    ///
    /// Returns a [`HubError`]: the store failed, so the room is not
    /// upgraded. Then the actor shows the error and waits for Retry.
    pub async fn upgrade_room_of(&self, member: MemberId) -> Result<(), HubError> {
        self.request(|reply| HubCommand::UpgradeRoomOf { member, reply })
            .await
    }

    /// M5 (`docs/design-m5.md`, section 13.6, "When"): returns when the hub
    /// answered one command, so after the steps of its start.
    ///
    /// # Errors
    ///
    /// [`HubError::Stopped`] when the hub task stopped.
    pub async fn ready(&self) -> Result<(), HubError> {
        self.request(|reply| HubCommand::Ready { reply }).await
    }

    /// #459 (`docs/design-agent-view.md`, section 6.3): a control tool of
    /// the moderator `caller` on the agent named `target`
    /// (`HubCommand::ModeratorControl`).
    ///
    /// # Errors
    ///
    /// Returns a [`HubError`].
    pub async fn moderator_control(
        &self,
        caller: MemberId,
        target: String,
        action: ControlAction,
    ) -> Result<ControlReceipt, HubError> {
        self.request(|reply| HubCommand::ModeratorControl {
            caller,
            target,
            action,
            reply,
        })
        .await
    }

    /// The updater (`docs/design-updater.md`, section 7.1): turns the hold
    /// on new work on or off (`HubCommand::SetUpdateHold`). Returns the
    /// agents that still work.
    ///
    /// # Errors
    ///
    /// Returns a [`HubError`]: [`HubError::Store`] when the read of the
    /// list fails. The flag changed also then.
    pub async fn set_update_hold(&self, on: bool) -> Result<Vec<WorkingMember>, HubError> {
        self.request(|reply| HubCommand::SetUpdateHold { on, reply })
            .await
    }

    /// Asks the hub to handle its queue and stop. Returns when it stopped, or
    /// at once when it already stopped.
    pub async fn shutdown(&self) {
        let (reply, done) = oneshot::channel();
        if self.tx.send(HubCommand::Shutdown { reply }).await.is_ok() {
            // A dropped reply also means that the hub stopped.
            let _ = done.await;
        }
    }
}

/// M5 (`docs/design-m5.md`, sections 13.1 and 13.2): a moderator of the fake
/// provider of the tests, for the `spec.moderator` of a test room. Each room
/// has a moderator.
#[cfg(test)]
pub(crate) fn test_moderator(name: &str) -> NewModerator {
    NewModerator {
        name: name.to_owned(),
        settings: crate::model::ModeratorSettings {
            about: String::new(),
            provider: crate::model::ProviderId::from("test-provider"),
            model: None,
            effort: None,
            prompt: format!("the prompt of {name}"),
            context_policy: None,
            compact_threshold: None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{MemberState, RoomState, RoomSummary};

    fn draft() -> MessageDraft {
        MessageDraft {
            to: vec!["impl".into()],
            body: "hello".into(),
            kind: None,
            reply_to: None,
            urgent: false,
        }
    }

    #[tokio::test]
    async fn a_task_that_answers_by_hand_gets_post_and_the_caller_gets_the_reply() {
        let (hub, mut rx) = HubHandle::channel(4);
        let answerer = tokio::spawn(async move {
            let Some(HubCommand::Post {
                origin,
                draft,
                reply,
            }) = rx.recv().await
            else {
                panic!("the first command is not Post");
            };
            assert_eq!(origin, PostOrigin::Member(MemberId::from("m1")));
            assert_eq!(draft.body, "hello");
            reply
                .send(Ok(PostReceipt {
                    seq: 7,
                    delivered_to: vec!["impl".into()],
                    to_human: false,
                    notice_seq: None,
                    waiting: None,
                }))
                .unwrap();
        });
        let receipt = hub
            .post(PostOrigin::Member(MemberId::from("m1")), draft())
            .await
            .unwrap();
        assert_eq!(receipt.seq, 7);
        assert_eq!(receipt.delivered_to, ["impl"]);
        answerer.await.unwrap();
    }

    #[tokio::test]
    async fn an_error_reply_reaches_the_caller() {
        let (hub, mut rx) = HubHandle::channel(4);
        tokio::spawn(async move {
            if let Some(HubCommand::SetMemberStatus { reply, .. }) = rx.recv().await {
                reply.send(Err(HubError::RoomClosed)).unwrap();
            }
        });
        let error = hub
            .set_member_status(MemberId::from("m"), MemberStatus::new(MemberState::Idle))
            .await
            .unwrap_err();
        assert!(matches!(error, HubError::RoomClosed));
    }

    #[tokio::test]
    async fn a_dropped_receiver_gives_stopped() {
        let (hub, rx) = HubHandle::channel(4);
        drop(rx);
        let error = hub
            .post(
                PostOrigin::Human {
                    room: RoomId::from("r"),
                },
                draft(),
            )
            .await
            .unwrap_err();
        assert!(matches!(error, HubError::Stopped));
        // Shutdown of a stopped hub returns at once.
        hub.shutdown().await;
    }

    #[tokio::test]
    async fn a_dropped_reply_gives_stopped() {
        let (hub, mut rx) = HubHandle::channel(4);
        tokio::spawn(async move {
            // The task takes the command and drops its reply sender.
            let _command = rx.recv().await;
        });
        let error = hub
            .claim_deliveries(MemberId::from("m"), InputId::from("i"))
            .await
            .unwrap_err();
        assert!(matches!(error, HubError::Stopped));
    }

    #[tokio::test]
    async fn each_method_sends_its_command() {
        let (hub, mut rx) = HubHandle::channel(8);
        let snapshot = RoomSnapshot {
            room: RoomSummary {
                full_auto_ending: false,
                full_auto: false,
                id: RoomId::from("r"),
                name: "n".into(),
                brief: String::new(),
                repo_path: None,
                state: RoomState::Running,
                last_seq: 0,
                created_at: 0,
                base_branch: None,
                settings: Default::default(),
                pause_reason: None,
                quiet: false,
                needs_routing: 0,
                read_seq: 0,
                close_proposal: None,
                has_moderator: false,
                needs_approval: 0,
                moderator_turns: 0,
                turns_used: 0,
                waiting: 0,
            },
            members: Vec::new(),
        };
        let expected = snapshot.clone();
        let answerer = tokio::spawn(async move {
            let mut seen = Vec::new();
            while let Some(command) = rx.recv().await {
                match command {
                    HubCommand::CreateRoom { reply, .. } => {
                        seen.push("create_room");
                        reply.send(Ok(snapshot.clone())).unwrap();
                    }
                    HubCommand::ClaimDeliveries { reply, .. } => {
                        seen.push("claim_deliveries");
                        reply.send(Ok(Claim::Nothing)).unwrap();
                    }
                    HubCommand::FinishInputs { outcome, reply, .. } => {
                        assert_eq!(
                            outcome,
                            InputOutcome::Retry {
                                count_attempt: true
                            }
                        );
                        seen.push("finish_inputs");
                        reply.send(Ok(())).unwrap();
                    }
                    HubCommand::Shutdown { reply } => {
                        seen.push("shutdown");
                        reply.send(()).unwrap();
                        break;
                    }
                    _ => panic!("not sent by this test"),
                }
            }
            seen
        });
        let spec = NewRoom {
            full_auto: false,
            name: "n".into(),
            brief: String::new(),
            repo_path: "/repo".into(),
            agents: Vec::new(),
            base_branch: None,
            settings: Default::default(),
            moderator: None,
        };
        assert_eq!(hub.create_room(spec).await.unwrap(), expected);
        assert_eq!(
            hub.claim_deliveries(MemberId::from("m"), InputId::from("i"))
                .await
                .unwrap(),
            Claim::Nothing
        );
        hub.finish_inputs(
            MemberId::from("m"),
            vec![InputId::from("i")],
            None,
            InputOutcome::Retry {
                count_attempt: true,
            },
        )
        .await
        .unwrap();
        hub.shutdown().await;
        assert_eq!(
            answerer.await.unwrap(),
            [
                "create_room",
                "claim_deliveries",
                "finish_inputs",
                "shutdown"
            ]
        );
    }

    #[test]
    fn the_error_texts_are_the_texts_of_design_5_3() {
        let cases: [(HubError, &str); 9] = [
            (
                HubError::RoomClosed,
                "the room is closed; do not send more messages",
            ),
            (
                HubError::UnknownMember {
                    name: "reviwer".into(),
                    members: vec!["impl".into(), "reviewer".into(), "human".into()],
                },
                "unknown member \"reviwer\"; members are: impl, reviewer, human",
            ),
            (HubError::EmptyBody, "the body is empty"),
            (
                HubError::BodyTooLarge {
                    bytes: 40112,
                    limit: 32768,
                },
                "the body has 40112 bytes; the limit is 32768. Put the content in a file and send the path",
            ),
            (
                HubError::AllNotAllowed,
                "only the human and the moderator can send to all; name the members",
            ),
            (
                HubError::UnknownReplyTo(99),
                "reply_to 99 is not a message of this room",
            ),
            (
                HubError::InvalidArguments("to is missing".into()),
                "invalid arguments: to is missing",
            ),
            (
                HubError::Store(StoreError::HubWriterTaken),
                "the room cannot store the message now; try one more time",
            ),
            (
                HubError::Stopped,
                "the room cannot store the message now; try one more time",
            ),
        ];
        for (error, text) in cases {
            assert_eq!(error.to_string(), text);
        }
    }

    #[test]
    fn the_error_texts_are_the_texts_of_design_m2_5_11() {
        let cases: [(HubError, &str); 11] = [
            (
                HubError::DuplicateSend { seconds: 12 },
                "you sent the same message to the same members 12 s ago; do not send it again",
            ),
            (
                HubError::NotModerator,
                "only the moderator can decide a message",
            ),
            (
                HubError::NotUndecided {
                    seq: 4,
                    state: RoutingState::Addressed,
                },
                "message #4 does not wait for a decision (it is addressed)",
            ),
            (
                HubError::AlreadyDecided {
                    seq: 4,
                    by: "lead".into(),
                },
                "message #4 is already decided by \"lead\"",
            ),
            (
                HubError::NoRouteTarget,
                "name at least one member other than you and the sender",
            ),
            (HubError::UnknownSeq(9), "#9 is not a message of this room"),
            (
                HubError::NoteTooLong { limit: 280 },
                "the note has more than 280 characters",
            ),
            (
                HubError::CloseProposalOpen(7),
                "a close proposal is open (#7); wait for the human",
            ),
            (
                HubError::InvalidRoomState {
                    state: RoomState::Closed,
                },
                "the room is closed; this action is not possible now",
            ),
            (
                HubError::TurnBudgetReached { budget: 25 },
                "the turn budget of 25 turns is used; raise it in the room settings",
            ),
            (
                HubError::InvalidSettings("depthCap must be 1 to 100".into()),
                "depthCap must be 1 to 100",
            ),
        ];
        for (error, text) in cases {
            assert_eq!(error.to_string(), text);
        }
    }

    #[test]
    fn the_error_texts_are_the_texts_of_design_m5_9_4() {
        let cases: [(HubError, &str); 11] = [
            (
                HubError::ModeratorRequired,
                "a room needs a moderator; choose one when you create the room, and replace it to change it",
            ),
            (
                HubError::NothingToAllow { seq: 41 },
                "message #41 names no agent that can get it; use redirect or refuse",
            ),
            (
                HubError::DecideEarlierFirst {
                    seq: 41,
                    earlier: 39,
                },
                "decide message #39 first: it is an earlier message of the same sender that waits",
            ),
            (
                HubError::ReasonRequired,
                "give the reason in one or two short sentences; the sender gets it",
            ),
            (
                HubError::WaitingLimit { limit: 5 },
                "5 of your messages wait for a decision; send no more until they are decided",
            ),
            (
                HubError::RefusedBefore { seq: 12 },
                "this message was refused as #12; do not send it again",
            ),
            (
                HubError::RosterTooLarge {
                    bytes: 70_000,
                    limit: 65_536,
                },
                "the prompts of the room have 70000 bytes; the limit is 65536. The moderator reads each prompt: make a prompt shorter",
            ),
            (
                HubError::SessionReplaced,
                "this session was replaced; end your turn",
            ),
            (
                HubError::NotUndecided {
                    seq: 4,
                    state: RoutingState::Routed,
                },
                "message #4 does not wait for a decision (it is routed)",
            ),
            (
                HubError::NotModerator,
                "only the moderator can decide a message",
            ),
            (
                HubError::AllNotAllowed,
                "only the human and the moderator can send to all; name the members",
            ),
        ];
        for (error, text) in cases {
            assert_eq!(error.to_string(), text);
        }
    }

    /// M5: `set_moderator` sends its command, and the caller gets the reply.
    #[tokio::test]
    async fn set_moderator_sends_its_command() {
        use crate::model::{ModeratorSettings, ProviderId};

        let (hub, mut rx) = HubHandle::channel(4);
        let answerer = tokio::spawn(async move {
            let Some(HubCommand::SetModerator {
                room,
                moderator,
                reply,
            }) = rx.recv().await
            else {
                panic!("the first command is not SetModerator");
            };
            assert_eq!(room, RoomId::from("r"));
            assert_eq!(moderator.name, "moderator");
            reply
                .send(Err(HubError::NotImplemented("set_moderator")))
                .unwrap();
        });
        let moderator = NewModerator {
            name: "moderator".into(),
            settings: ModeratorSettings {
                about: String::new(),
                provider: ProviderId::from("p"),
                model: None,
                effort: None,
                prompt: "decide".into(),
                context_policy: None,
                compact_threshold: None,
            },
        };
        let error = hub
            .set_moderator(RoomId::from("r"), moderator)
            .await
            .unwrap_err();
        assert!(matches!(error, HubError::NotImplemented("set_moderator")));
        answerer.await.unwrap();
    }

    /// #459: `moderator_control` sends its command, and the caller gets the
    /// reply. `Debug` of the action prints no keep text.
    #[tokio::test]
    async fn moderator_control_sends_its_command() {
        let (hub, mut rx) = HubHandle::channel(4);
        let answerer = tokio::spawn(async move {
            let Some(HubCommand::ModeratorControl {
                caller,
                target,
                action,
                reply,
            }) = rx.recv().await
            else {
                panic!("the first command is not ModeratorControl");
            };
            assert_eq!(caller, MemberId::from("lead"));
            assert_eq!(target, "impl");
            assert_eq!(action.kind(), ControlKind::Compact);
            reply
                .send(Ok(ControlReceipt {
                    member: target,
                    action: action.kind(),
                    status: ControlStatus::Queued,
                }))
                .unwrap();
        });
        let action = ControlAction::Compact {
            keep: Some("the secret plan".into()),
        };
        let debug = format!("{action:?}");
        assert!(!debug.contains("secret"), "{debug}");
        let receipt = hub
            .moderator_control(MemberId::from("lead"), "impl".into(), action)
            .await
            .unwrap();
        assert_eq!(
            receipt,
            ControlReceipt {
                member: "impl".into(),
                action: ControlKind::Compact,
                status: ControlStatus::Queued,
            }
        );
        answerer.await.unwrap();
        assert_eq!(ControlAction::StopTurn.kind(), ControlKind::StopTurn);
        assert_eq!(ControlAction::Restart.kind(), ControlKind::Restart);
    }

    /// The updater (`docs/design-updater.md`, section 7.1):
    /// `set_update_hold` sends its command, and the caller gets the reply.
    #[tokio::test]
    async fn set_update_hold_sends_its_command() {
        let (hub, mut rx) = HubHandle::channel(4);
        let answerer = tokio::spawn(async move {
            let Some(HubCommand::SetUpdateHold { on, reply }) = rx.recv().await else {
                panic!("the first command is not SetUpdateHold");
            };
            assert!(on);
            reply
                .send(Ok(vec![WorkingMember {
                    room: "billing".into(),
                    member: "impl".into(),
                    state: MemberState::Running,
                }]))
                .unwrap();
        });
        let working = hub.set_update_hold(true).await.unwrap();
        assert_eq!(working.len(), 1);
        assert_eq!(working[0].state, MemberState::Running);
        answerer.await.unwrap();
    }

    /// Each M2 method sends its command, and the caller gets the reply.
    #[tokio::test]
    async fn each_m2_method_sends_its_command() {
        use crate::model::{CatchUp, DecisionDraft, NewAgent, ProviderId, RoomPatch};

        let (hub, mut rx) = HubHandle::channel(16);
        let answerer = tokio::spawn(async move {
            let mut seen = Vec::new();
            while let Some(command) = rx.recv().await {
                let name = match command {
                    HubCommand::UpdateRoom { reply, .. } => {
                        drop(reply.send(Err(HubError::NotImplemented("update_room"))));
                        "update_room"
                    }
                    HubCommand::SetRoomState { reply, .. } => {
                        drop(reply.send(Err(HubError::NotImplemented("set_room_state"))));
                        "set_room_state"
                    }
                    HubCommand::AddMember { reply, .. } => {
                        drop(reply.send(Err(HubError::NotImplemented("add_member"))));
                        "add_member"
                    }
                    HubCommand::RemoveMember { reply, .. } => {
                        drop(reply.send(Ok(())));
                        "remove_member"
                    }
                    HubCommand::Decide { reply, .. } => {
                        drop(reply.send(Err(HubError::NotModerator)));
                        "decide"
                    }
                    HubCommand::Continue { reply, .. } => {
                        drop(reply.send(Err(HubError::UnknownSeq(3))));
                        "continue"
                    }
                    HubCommand::ProposeClose { reply, .. } => {
                        drop(reply.send(Err(HubError::CloseProposalOpen(2))));
                        "propose_close"
                    }
                    HubCommand::AnswerClose { reply, .. } => {
                        drop(reply.send(Err(HubError::NotImplemented("answer_close"))));
                        "answer_close"
                    }
                    HubCommand::MarkRead { reply, .. } => {
                        drop(reply.send(Ok(())));
                        "mark_read"
                    }
                    HubCommand::Shutdown { reply } => {
                        let _ = reply.send(());
                        break;
                    }
                    _ => panic!("not sent by this test"),
                };
                seen.push(name);
            }
            seen
        });
        let room = RoomId::from("r");
        let patch = RoomPatch {
            brief: None,
            settings: None,
        };
        assert!(hub.update_room(room.clone(), patch).await.is_err());
        assert!(
            hub.set_room_state(room.clone(), RoomAction::Pause)
                .await
                .is_err()
        );
        let member = NewMember {
            agent: NewAgent {
                about: String::new(),
                name: "a".into(),
                role: String::new(),
                provider: ProviderId::from("p"),
                model: None,
                effort: None,
                prompt: String::new(),
                is_moderator: false,
                worktree: false,
                permission_preset: crate::model::PermissionPreset::FullAuto,
                context_policy: None,
                compact_threshold: None,
            },
            catch_up: CatchUp::default(),
            adopt: None,
        };
        assert!(hub.add_member(room.clone(), member).await.is_err());
        hub.remove_member(MemberId::from("m")).await.unwrap();
        let decision = DecisionDraft::Refuse {
            reason: Some("no".into()),
        };
        assert!(matches!(
            hub.decide(
                PostOrigin::Member(MemberId::from("m")),
                room.clone(),
                1,
                decision
            )
            .await,
            Err(HubError::NotModerator)
        ));
        assert!(matches!(
            hub.continue_message(room.clone(), 3).await,
            Err(HubError::UnknownSeq(3))
        ));
        assert!(matches!(
            hub.propose_close(MemberId::from("m"), "done".into()).await,
            Err(HubError::CloseProposalOpen(2))
        ));
        assert!(hub.answer_close(room.clone(), true).await.is_err());
        hub.mark_read(room, 4).await.unwrap();
        hub.shutdown().await;
        assert_eq!(
            answerer.await.unwrap(),
            [
                "update_room",
                "set_room_state",
                "add_member",
                "remove_member",
                "decide",
                "continue",
                "propose_close",
                "answer_close",
                "mark_read"
            ]
        );
    }
}
