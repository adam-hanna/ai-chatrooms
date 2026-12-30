//! The hub task: it owns the [`HubWriter`] and handles one [`HubCommand`] at a
//! time (PRD 5, "Rules the implementation must keep", PRD 7.1, 7.2, 7.4;
//! `docs/design.md`, section 4.1; `docs/design-m2.md`, section 5).
//!
//! The rules of the task:
//!
//! - It waits only for the store. [`SupervisorLink`] and [`EventSink`] never
//!   block, so a slow supervisor or a slow webview cannot stop the hub, and no
//!   cycle of waits exists.
//! - It keeps no source of truth in memory. Each command reads the rows that
//!   it needs from the store before its write. The hub is the only writer of
//!   the hub tables, so these reads are current. The four values in memory
//!   are derived, and a restart loses no message by their loss
//!   (`docs/design-m2.md`, section 5.1): `last_turn_depths`, `slot_waiters`,
//!   `deadlines` and `input_revs`. The updater adds the hold on new work
//!   (`update_hold`, `parked` and `wake_after_hold`, `hold.rs`): a restart
//!   ends the hold, and the start arms each deadline again from the store.
//! - A command writes in as few transactions as it can. After its last
//!   commit the command does no step that can fail. It emits the UI events,
//!   then signals the supervisor, then answers the caller, with the values
//!   that it read before the write and the rows that the write returned.
//!   Thus a listener or a woken member always finds the committed rows, the
//!   events of new messages come in `seq` order, and a caller that has its
//!   answer knows that the events and the signals of its command are out.
//! - A store error answers the command with [`HubError::Store`]. The write did
//!   not occur, and the task continues.
//! - A caller that dropped its reply does not undo a committed post: the
//!   message stays, and the events and the wakes occur.
//! - The supervisor actor owns each input that it claims, until a
//!   `FinishInputs` names it (`docs/design.md`, section 4.1, "Who returns a
//!   claimed input"). The hub adds one safety: when it sees that the caller
//!   of a claim dropped its reply, it returns the deliveries to `pending`
//!   with no attempt counted (a second write) and wakes the member. When the
//!   caller drops its reply after the answer, the hub cannot see it.
//! - The loop waits for the next command or for the first deadline of the
//!   escalation timer (`moderation::on_deadline`). A deadline is one step, as
//!   a command is.
//! - `Shutdown` closes the queue. The task handles each command that is
//!   already in the queue, answers each `Shutdown`, and ends. A later call of
//!   the handle gets [`HubError::Stopped`].
//!
//! The M2 parts are in their own files, as `impl Hub` blocks with the hooks
//! of `docs/design-m2.md`, section 5.2: `lifecycle.rs`, `moderation.rs`,
//! `batch.rs`, and the pure functions of `guardrails.rs`.
//!
//! Message bodies are not logged.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::Arc;

use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use super::guardrails::{self, ClaimFacts, ClaimGate};
use super::members::agent_fields;
use super::routing::{cap_applies, depth, moderator_of, route, wait_reason};
use super::validate::{stored_about, validate_create_room, validate_draft};
use super::{
    Claim, HUB_CHANNEL_CAPACITY, HubCommand, HubError, HubHandle, PartialRevs, PostOrigin, Reply,
    SupervisorLink,
};
use crate::clock::{SystemClock, WallClock};
use crate::events::{EventSink, UiEvent};
use crate::model::{
    CatchUp, ContextPolicy, ContextRevs, DEFAULT_COMPACT_THRESHOLD, DeliveryState,
    HUMAN_MEMBER_NAME, Hold, HoldReason, InputId, LaunchEnv, MODERATOR_ROLE, Member, MemberId,
    MemberKind, MemberState, MemberStatus, MemberView, Message, MessageDraft, MessageView,
    NewModerator, NewRoom, PauseReason, PermissionPreset, PostReceipt, REFUSED_RESEND_WINDOW, Room,
    RoomEventKind, RoomEventView, RoomId, RoomSnapshot, RoomState, RoomSummary, RoutingState, Seq,
    TurnId, UnixMillis, clamp_compact_threshold,
};
use crate::store::{HubWriter, InputOutcome, Store, StoreError};
use crate::worktree::plan;

/// The options of [`spawn_hub_with`].
#[derive(Clone)]
pub struct HubOptions {
    /// The wall clock of the hub. The app gives a [`SystemClock`].
    pub clock: Arc<dyn WallClock>,
}

impl Default for HubOptions {
    fn default() -> Self {
        Self {
            clock: Arc::new(SystemClock),
        }
    }
}

/// Starts the hub task with the system clock. Returns its handle and the
/// task.
///
/// Run [`HubWriter::recover`] before this call, at startup: the hub does not
/// reset the deliveries that an earlier core left `in_turn`.
pub fn spawn_hub(
    writer: HubWriter,
    store: Store,
    link: Arc<dyn SupervisorLink>,
    events: Arc<dyn EventSink>,
) -> (HubHandle, JoinHandle<()>) {
    spawn_hub_with(writer, store, link, events, HubOptions::default())
}

/// Starts the hub task with these options. Returns its handle and the task.
pub fn spawn_hub_with(
    writer: HubWriter,
    store: Store,
    link: Arc<dyn SupervisorLink>,
    events: Arc<dyn EventSink>,
    options: HubOptions,
) -> (HubHandle, JoinHandle<()>) {
    spawn_hub_with_start(writer, store, link, events, options, HubStart::default())
}

/// The updater (`docs/design-updater.md`, section 7.1): the facts of this
/// start of the hub, for [`spawn_hub_with_start`]. The default is a normal
/// start.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HubStart {
    /// The first start after an update that the app installed. The update
    /// service (U5) sets it from its own record of the update. Then each
    /// gate item of a room with an active moderator whose time limit passed
    /// gets a new limit that starts at this start, in place of the
    /// escalation at once ([`Hub::arm_deadlines`]): the hold on new work
    /// held the moderator, and the restart stopped it.
    pub after_update: bool,
}

/// [`spawn_hub_with`] with the facts of this start ([`HubStart`]).
pub fn spawn_hub_with_start(
    writer: HubWriter,
    store: Store,
    link: Arc<dyn SupervisorLink>,
    events: Arc<dyn EventSink>,
    options: HubOptions,
    start: HubStart,
) -> (HubHandle, JoinHandle<()>) {
    let (handle, rx) = HubHandle::channel(HUB_CHANNEL_CAPACITY);
    let mut hub = hub_with(writer, store, link, events, options);
    hub.after_update = start.after_update;
    let task = tokio::spawn(async move {
        drop(hub.run(rx).await);
    });
    (handle, task)
}

/// The hub of [`spawn_hub_with`], before its task starts.
fn hub_with(
    writer: HubWriter,
    store: Store,
    link: Arc<dyn SupervisorLink>,
    events: Arc<dyn EventSink>,
    options: HubOptions,
) -> Hub {
    Hub::new(writer, store, link, events, options.clock)
}

/// The effects of a command, after its commit and before its answer, in
/// this order: the UI events, then `member_added`, then `stop_member`, then
/// `wake`, then `urgent`.
#[derive(Default)]
pub(super) struct After {
    pub(super) events: Vec<UiEvent>,
    pub(super) added: Vec<MemberId>,
    /// `(member, end_session)` for `SupervisorLink::stop_member`.
    pub(super) stops: Vec<(MemberId, bool)>,
    pub(super) wakes: Vec<MemberId>,
    /// M4: the agents with a delivery of a stored urgent message, for
    /// `SupervisorLink::urgent` after their wake (`docs/design-m4.md`,
    /// section 7.4).
    pub(super) urgents: Vec<MemberId>,
}

/// M4 (`docs/design-m4.md`, section 7.4): the agents that get
/// `SupervisorLink::urgent` for a committed message. Each agent with a
/// delivery of the message, when the stored message is urgent; else none.
/// It reads `urgent` of the stored row, so it gives nothing until the hub
/// stores urgent messages (issue 2.1).
pub(super) fn urgent_recipients(message: &Message, recipients: &[&Member]) -> Vec<MemberId> {
    if !message.urgent {
        return Vec::new();
    }
    recipients
        .iter()
        .filter(|member| member.kind == MemberKind::Agent)
        .map(|member| member.id.clone())
        .collect()
}

/// M5 (`docs/design-m5.md`, section 13.2): the moderator row of a new room.
/// No `cwd`, no worktree, the preset Ask, the role `moderator`. `seen` and
/// `roster_at` as for each agent of the create.
fn moderator_row(room: &Room, moderator: NewModerator, seen: ContextRevs) -> Member {
    let settings = moderator.settings;
    Member {
        id: MemberId::new_v7(),
        room_id: room.id.clone(),
        name: moderator.name,
        kind: MemberKind::Agent,
        role: MODERATOR_ROLE.to_owned(),
        about: stored_about(&settings.about),
        is_moderator: true,
        provider: Some(settings.provider),
        model: settings.model,
        effort: settings.effort,
        prompt: settings.prompt,
        permission_preset: Some(PermissionPreset::Ask),
        launch_env: LaunchEnv::Native,
        cwd: None,
        status: MemberStatus::new(MemberState::Starting),
        joined_seq: 0,
        removed_at: None,
        worktree_path: None,
        branch: None,
        catch_up: CatchUp::default(),
        seen,
        context_policy: settings
            .context_policy
            .unwrap_or_else(|| ContextPolicy::default_for(true)),
        compact_threshold: settings
            .compact_threshold
            .map_or(DEFAULT_COMPACT_THRESHOLD, |threshold| {
                clamp_compact_threshold(f64::from(threshold))
            }),
        prompt_rev: 0,
        adopt_session: None,
        replace_count: 0,
        roster_at: 0,
    }
}

/// The state of the hub task.
pub(super) struct Hub {
    pub(super) writer: HubWriter,
    pub(super) store: Store,
    pub(super) link: Arc<dyn SupervisorLink>,
    pub(super) events: Arc<dyn EventSink>,
    /// The only source of the wall time of the hub.
    pub(super) clock: Arc<dyn WallClock>,
    /// For each member: the highest depth of the input messages of its last
    /// delivery turn (a finish with `Done` or a counted retry: the agent got
    /// the messages). A message from a turn with no input message, such as
    /// a turn that the CLI started by itself (issue #195), takes the depth of
    /// that turn (PRD 7.1). Kept in memory only: such a turn needs a live
    /// agent process, and no agent process outlives the core.
    pub(super) last_turn_depths: HashMap<MemberId, u32>,
    /// The members that wait for a turn slot of their room, in order
    /// (the concurrency guardrail, PRD 7.5).
    pub(super) slot_waiters: HashMap<RoomId, VecDeque<MemberId>>,
    /// The escalation timer of PRD 7.3: the deadline of each message that
    /// the moderator has not decided, in time order.
    pub(super) deadlines: BTreeSet<(UnixMillis, RoomId, Seq)>,
    /// The parts of the context that each claimed input carries
    /// (`docs/design-m2.md`, section 7.1; `docs/design-m3.md`, section 8.5).
    pub(super) input_revs: HashMap<InputId, PartialRevs>,
    /// The updater (`docs/design-updater.md`, section 7.1): the hold on new
    /// work is on. In memory only: a new hub task starts with no hold.
    pub(super) update_hold: bool,
    /// The gate items whose time limit passed during the hold, with the
    /// timeout of their room in milliseconds (`hold.rs`). At "off" each one
    /// gets a new deadline that starts at "off".
    pub(super) parked: BTreeMap<(RoomId, Seq), UnixMillis>,
    /// The wakes of an "off" could not be sent (a failed read): the next
    /// "off" tries them again.
    pub(super) wake_after_hold: bool,
    /// The updater: this start is the first start after an update
    /// ([`HubStart::after_update`]). Only `arm_deadlines` reads it.
    pub(super) after_update: bool,
}

impl Hub {
    pub(super) fn new(
        writer: HubWriter,
        store: Store,
        link: Arc<dyn SupervisorLink>,
        events: Arc<dyn EventSink>,
        clock: Arc<dyn WallClock>,
    ) -> Self {
        Self {
            writer,
            store,
            link,
            events,
            clock,
            last_turn_depths: HashMap::new(),
            slot_waiters: HashMap::new(),
            deadlines: BTreeSet::new(),
            input_revs: HashMap::new(),
            update_hold: false,
            parked: BTreeMap::new(),
            wake_after_hold: false,
            after_update: false,
        }
    }

    /// Handles the commands until the queue is closed and empty. Returns the
    /// writer, so that a test can start a new hub on the same database.
    pub(super) async fn run(mut self, mut rx: mpsc::Receiver<HubCommand>) -> HubWriter {
        let mut stops: Vec<oneshot::Sender<()>> = Vec::new();
        // M5 (`docs/design-m5.md`, sections 13.6 and 13.8): each room that
        // is not closed is upgraded before the first command and before the
        // deadlines.
        self.upgrade_rooms().await;
        // The escalation timer reads the undecided messages before the
        // first command (`docs/design-m2.md`, section 5.10).
        self.arm_deadlines().await;
        // The supervisor starts the agents now: a new session gets the
        // context of now (`docs/design-m2.md`, section 7.1).
        self.seen_at_startup().await;
        loop {
            let timer = match self.deadlines.first() {
                Some((at, _, _)) => self.clock.sleep_until(*at),
                None => Box::pin(std::future::pending()),
            };
            // `biased`: a due deadline goes before the next command, so the
            // order of the two does not depend on chance.
            let command = tokio::select! {
                biased;
                () = timer => {
                    self.on_deadline().await;
                    continue;
                }
                command = rx.recv() => command,
            };
            let Some(command) = command else {
                break;
            };
            if let Some(stop) = self.handle(command).await {
                if stops.is_empty() {
                    tracing::info!(
                        queued = rx.len(),
                        "the hub stops after the commands in its queue"
                    );
                }
                // A closed receiver keeps the commands that are in the queue
                // and refuses new ones.
                rx.close();
                stops.push(stop);
            }
        }
        for stop in stops {
            // A dropped receiver also means that the hub stopped.
            let _ = stop.send(());
        }
        tracing::info!("the hub stopped");
        self.writer
    }

    /// Handles one command. Returns the reply of a `Shutdown`, which `run`
    /// answers when the queue is empty.
    pub(super) async fn handle(&mut self, command: HubCommand) -> Option<oneshot::Sender<()>> {
        match command {
            HubCommand::CreateRoom { spec, reply } => {
                let result = self.create_room(spec).await;
                self.answer("create_room", reply, result);
            }
            HubCommand::Post {
                origin,
                draft,
                reply,
            } => {
                // M5 (`docs/design-m5.md`, section 10.2): a session that was
                // replaced sends nothing.
                let result = match self.refuse_replaced(&origin).await {
                    Ok(()) => self.post(origin, &draft).await,
                    Err(error) => Err(error),
                };
                self.answer("post", reply, result);
            }
            HubCommand::ClaimDeliveries {
                member,
                input,
                reply,
            } => self.claim(&member, &input, reply).await,
            HubCommand::FinishInputs {
                member,
                inputs,
                turn,
                outcome,
                reply,
            } => {
                let result = self
                    .finish_inputs(&member, &inputs, turn.as_ref(), outcome)
                    .await;
                self.answer("finish_inputs", reply, result);
            }
            HubCommand::SetMemberStatus {
                member,
                status,
                reply,
            } => {
                let result = self.set_member_status(&member, status).await;
                self.answer("set_member_status", reply, result);
            }
            HubCommand::Shutdown { reply } => return Some(reply),
            HubCommand::UpdateRoom { room, patch, reply } => {
                let result = self.update_room(&room, patch).await;
                self.answer("update_room", reply, result);
            }
            HubCommand::SetRoomFullAuto {
                room,
                on,
                expected,
                reply,
            } => {
                let result = self.set_room_full_auto(&room, on, expected).await;
                self.answer("set_room_full_auto", reply, result);
            }
            HubCommand::SetRoomState {
                room,
                action,
                reply,
            } => {
                let result = self.set_room_state(&room, action).await;
                self.answer("set_room_state", reply, result);
            }
            HubCommand::AddMember {
                room,
                member,
                reply,
            } => {
                let result = self.add_member(&room, member).await;
                self.answer("add_member", reply, result);
            }
            HubCommand::RemoveMember { member, reply } => {
                let result = self.remove_member(&member).await;
                self.answer("remove_member", reply, result);
            }
            HubCommand::Decide {
                origin,
                room,
                seq,
                decision,
                reply,
            } => {
                // M5 (section 10.2): a session that was replaced decides
                // nothing.
                let result = match self.refuse_replaced(&origin).await {
                    Ok(()) => self.decide(origin, &room, seq, decision).await,
                    Err(error) => Err(error),
                };
                self.answer("decide", reply, result);
            }
            HubCommand::Continue { room, seq, reply } => {
                let result = self.continue_capped(&room, seq).await;
                self.answer("continue", reply, result);
            }
            HubCommand::ProposeClose {
                member,
                summary,
                reply,
            } => {
                // M5 (section 10.2): a session that was replaced proposes
                // no close.
                match self
                    .refuse_replaced(&PostOrigin::Member(member.clone()))
                    .await
                {
                    // It answers itself: a failure after its first commit
                    // has its own log line.
                    Ok(()) => self.propose_close(&member, summary, reply).await,
                    Err(error) => self.answer("propose_close", reply, Err(error)),
                }
            }
            HubCommand::AnswerClose {
                room,
                accept,
                reply,
            } => {
                let result = self.answer_close(&room, accept).await;
                self.answer("answer_close", reply, result);
            }
            HubCommand::MarkRead { room, seq, reply } => {
                let result = self.mark_read(&room, seq).await;
                self.answer("mark_read", reply, result);
            }
            // M3 (`docs/design-m3.md`, section 11.1): `members.rs`.
            HubCommand::EditMember {
                member,
                settings,
                expected_preset,
                reply,
            } => {
                let result = self.edit_member(&member, &settings, expected_preset).await;
                self.answer("edit_member", reply, result);
            }
            HubCommand::ResetSeen {
                member,
                card,
                reply,
            } => {
                let result = self.reset_seen(&member, &card).await;
                self.answer("reset_seen", reply, result);
            }
            HubCommand::MemberEvent {
                member,
                kind,
                reply,
            } => {
                let result = self.member_event(&member, kind).await;
                self.answer("member_event", reply, result);
            }
            HubCommand::MeasureCompaction {
                member,
                after,
                reply,
            } => {
                let result = self.measure_compaction(&member, after).await;
                self.answer("measure_compaction", reply, result);
            }
            // M4 (`docs/design-m4.md`, sections 7.4 and 8.3): `members.rs`.
            HubCommand::ClaimUrgent {
                member,
                input,
                reply,
            } => {
                let result = self.claim_urgent(&member, &input).await;
                self.answer_claim("claim_urgent", &member, &input, reply, result)
                    .await;
            }
            HubCommand::DeleteRoom { room, reply } => {
                let result = self.delete_room(&room).await;
                self.answer("delete_room", reply, result);
            }
            HubCommand::Ready { reply } => {
                // The caller can be gone: nothing changed.
                let _ = reply.send(Ok(()));
            }
            // M5 (`docs/design-m5.md`, section 9.1): `members.rs`.
            HubCommand::SetModerator {
                room,
                moderator,
                reply,
            } => {
                let result = self.set_moderator(&room, moderator).await;
                self.answer("set_moderator", reply, result);
            }
            HubCommand::UpgradeRoomOf { member, reply } => {
                let result = self.upgrade_room_of(&member).await;
                self.answer("upgrade_room_of", reply, result);
            }
            // #459 (`docs/design-agent-view.md`, section 6.3): `control.rs`.
            HubCommand::ModeratorControl {
                caller,
                target,
                action,
                reply,
            } => {
                let result = self.moderator_control(&caller, &target, action).await;
                self.answer("moderator_control", reply, result);
            }
            // The updater (`docs/design-updater.md`, section 7.1): `hold.rs`.
            HubCommand::SetUpdateHold { on, reply } => {
                let result = self.set_update_hold(on).await;
                self.answer("set_update_hold", reply, result);
            }
        }
        None
    }

    /// M5 (`docs/design-m5.md`, section 10.2): `Ok` unless `origin` is a
    /// member whose session was replaced ([`Self::session_replaced`]).
    async fn refuse_replaced(&self, origin: &PostOrigin) -> Result<(), HubError> {
        match origin {
            PostOrigin::Human { .. } => Ok(()),
            PostOrigin::Member(member) => {
                if self.session_replaced(member).await? {
                    tracing::debug!(member = %member, "the hub refused a call of a session that was replaced");
                    Err(HubError::SessionReplaced)
                } else {
                    Ok(())
                }
            }
        }
    }

    /// M5 (`docs/design-m5.md`, section 10.2): `true` when the member runs a
    /// session that was replaced: its open session row has a lower
    /// `replace_count` than its member row. A fact of two stored rows. A
    /// member with `replace_count` 0 needs no second read. A member with no
    /// open session row is not refused: the new session can call the bus in
    /// its first turn before its row is written, and the old process has no
    /// token after the revoke of the replace. An unknown member is not
    /// refused here: the command gives its own error.
    pub(super) async fn session_replaced(&self, member: &MemberId) -> Result<bool, HubError> {
        let Some(row) = self.store.member(member).await? else {
            return Ok(false);
        };
        if row.replace_count == 0 {
            return Ok(false);
        }
        Ok(self
            .store
            .open_session_replace_count(member)
            .await?
            .is_some_and(|open| open < row.replace_count))
    }

    /// M5 (`docs/design-m5.md`, sections 13.6 and 13.8): at the start of the
    /// hub task, `members::upgrade_room` for each room that is not closed.
    /// A failure is logged: the next start tries again.
    async fn upgrade_rooms(&mut self) {
        let rooms = match self.store.rooms().await {
            Ok(rooms) => rooms,
            Err(error) => {
                tracing::error!(%error, "cannot read the rooms for their upgrade");
                return;
            }
        };
        let mut after = After::default();
        for room in rooms.iter().filter(|room| room.state != RoomState::Closed) {
            if let Err(error) = self.upgrade_room(room, &mut after).await {
                tracing::error!(room = %room.id, %error, "cannot upgrade a room");
            }
        }
        self.apply(after);
    }

    /// Does the effects of a command, then answers it. Thus a caller that has
    /// the answer knows that the events and the signals of its command are
    /// out.
    pub(super) fn answer<T>(
        &self,
        command: &'static str,
        reply: Reply<T>,
        result: Result<(T, After), HubError>,
    ) {
        match result {
            Ok((value, after)) => {
                self.apply(after);
                if reply.send(Ok(value)).is_err() {
                    tracing::debug!(command, "the caller dropped its reply; the change stays");
                }
            }
            Err(error) => {
                match &error {
                    HubError::Store(store) => tracing::error!(
                        command,
                        error = %store,
                        "the store failed; the command changed nothing"
                    ),
                    other => tracing::debug!(command, error = %other, "the hub refused a command"),
                }
                // The caller can be gone. Nothing was written, so nothing is lost.
                let _ = reply.send(Err(error));
            }
        }
    }

    pub(super) fn apply(&self, after: After) {
        for event in after.events {
            self.events.emit(event);
        }
        for member in after.added {
            self.link.member_added(member);
        }
        for (member, end_session) in after.stops {
            self.link.stop_member(member, end_session);
        }
        for member in after.wakes {
            self.link.wake(member);
        }
        // M4 (section 7.4): after the wakes, so that an idle member claims
        // as for each message.
        for member in after.urgents {
            self.link.urgent(member);
        }
    }

    // ----- Reads. Each one comes before the write of its command. -----

    pub(super) async fn member_row(&self, id: &MemberId) -> Result<Member, HubError> {
        self.store
            .member(id)
            .await?
            .ok_or_else(|| HubError::MemberNotFound(id.clone()))
    }

    pub(super) async fn room_row(&self, id: &RoomId) -> Result<Room, HubError> {
        self.store
            .room(id)
            .await?
            .ok_or_else(|| HubError::RoomNotFound(id.clone()))
    }

    /// The count of `pending` deliveries of each member of the room.
    pub(super) async fn pending_counts(
        &self,
        room: &RoomId,
    ) -> Result<HashMap<MemberId, u32>, HubError> {
        Ok(self.store.pending_counts(room).await?.into_iter().collect())
    }

    pub(super) async fn pending_of(&self, member: &Member) -> Result<u32, HubError> {
        Ok(self
            .pending_counts(&member.room_id)
            .await?
            .get(&member.id)
            .copied()
            .unwrap_or(0))
    }

    /// The summary of a room row, with its roster and its count of messages
    /// that wait for the human.
    // `allow`, not `expect`: `lifecycle.rs` (#218) and `moderation.rs` (#219)
    // call it, and must not edit this file to remove an `expect`.
    #[allow(dead_code, reason = "the hub files of wave 2 call it (#218, #219)")]
    pub(super) async fn summary_of(&self, room: &Room) -> Result<RoomSummary, HubError> {
        let roster = self.store.members(&room.id).await?;
        let needs_human = self.store.needs_human_count(&room.id).await?;
        let waiting = self.store.waiting_count(&room.id).await?;
        Ok(RoomSummary::from_room(room, &roster, needs_human).with_waiting(waiting))
    }

    /// M5 (`docs/design-m5.md`, sections 6.3 and 9.3): the summary of a room
    /// with `waiting`, the count of messages in `needs_routing`, as the store
    /// has it now. Each `RoomChanged` of the hub uses it. It can run after a
    /// commit: a failed read is logged and gives the count 0, and the next
    /// `RoomChanged` of the room gives the count again.
    pub(super) async fn summary(
        &self,
        room: &Room,
        roster: &[Member],
        needs_human: u32,
    ) -> RoomSummary {
        let waiting = match self.store.waiting_count(&room.id).await {
            Ok(waiting) => waiting,
            Err(error) => {
                tracing::warn!(room = %room.id, %error, "cannot count the messages that wait for the moderator");
                0
            }
        };
        RoomSummary::from_room(room, roster, needs_human).with_waiting(waiting)
    }

    /// The room, the sender and the roster of a post. `from` comes from the
    /// origin, never from the draft (PRD 7.1).
    pub(super) async fn sender_of(
        &self,
        origin: PostOrigin,
    ) -> Result<(Room, Member, Vec<Member>), HubError> {
        match origin {
            PostOrigin::Human { room } => {
                let room = self.room_row(&room).await?;
                let roster = self.store.members(&room.id).await?;
                let human = roster
                    .iter()
                    .find(|member| member.kind == MemberKind::Human && member.removed_at.is_none())
                    .cloned()
                    .ok_or_else(|| {
                        HubError::Store(StoreError::Corrupt(format!(
                            "room {} has no human member",
                            room.id
                        )))
                    })?;
                Ok((room, human, roster))
            }
            PostOrigin::Member(id) => {
                let sender = self.member_row(&id).await?;
                let room = self.room_row(&sender.room_id).await?;
                let roster = self.store.members(&room.id).await?;
                Ok((room, sender, roster))
            }
        }
    }

    /// Reads the quiet state of a room again (`docs/design-m2.md`, section
    /// 5.5). When it changed, writes it and adds `RoomChanged` to `after`.
    /// A failure is logged: the flag is a view, and the next step reads it
    /// again.
    pub(super) async fn refresh_quiet(&mut self, room: &RoomId, after: &mut After) {
        if let Err(error) = self.try_refresh_quiet(room, after).await {
            tracing::warn!(room = %room, %error, "cannot update the quiet flag of a room");
        }
    }

    async fn try_refresh_quiet(
        &mut self,
        room: &RoomId,
        after: &mut After,
    ) -> Result<(), HubError> {
        let mut row = self.room_row(room).await?;
        let members = self.store.members(room).await?;
        let pending = self.store.pending_counts(room).await?;
        let slots = self.store.turn_slots(room).await?;
        let quiet = guardrails::is_quiet(&row, &members, &pending, slots.len());
        if quiet == row.quiet {
            return Ok(());
        }
        self.writer.set_quiet(room, quiet).await?;
        row.quiet = quiet;
        let needs_human = self.store.needs_human_count(room).await?;
        after.events.push(UiEvent::RoomChanged(
            self.summary(&row, &members, needs_human).await,
        ));
        Ok(())
    }

    /// Writes a room event and adds its `room://event` to `after`.
    pub(super) async fn room_event(
        &mut self,
        room: &RoomId,
        kind: RoomEventKind,
        after: &mut After,
    ) -> Result<(), HubError> {
        let event = self
            .writer
            .append_room_event(room, &kind, self.clock.now())
            .await?;
        after
            .events
            .push(UiEvent::RoomEvent(RoomEventView::from_event(&event)));
        Ok(())
    }

    // ----- Commands -----

    /// `CreateRoom`: a running room with the agents and one human member.
    async fn create_room(&mut self, spec: NewRoom) -> Result<(RoomSnapshot, After), HubError> {
        // The updater (`docs/design-updater.md`, section 7.1): a new room
        // starts its agents, so the hold refuses it.
        self.refuse_during_hold("create_room")?;
        // The names of each room, also the closed ones: `rooms.name` is unique.
        let existing: Vec<String> = self
            .store
            .rooms()
            .await?
            .into_iter()
            .map(|room| room.name)
            .collect();
        validate_create_room(&spec, &existing)?;

        let room = Room {
            // Issue #500 (`docs/design-m3.md`, section 19.7): the switch of
            // the wizard or of the template. The rows of the agents keep the
            // preset of their form.
            full_auto: spec.full_auto,
            id: RoomId::new_v7(),
            name: spec.name,
            brief: spec.brief,
            repo_path: Some(spec.repo_path.clone()),
            state: RoomState::Running,
            next_seq: 1,
            created_at: self.clock.now(),
            base_branch: spec.base_branch,
            settings: spec.settings,
            pause_reason: None,
            quiet: false,
            read_seq: 0,
            turns_used: 0,
            roster_rev: 0,
            brief_rev: 0,
            close_proposal: None,
            moderator_turns: 0,
        };
        // The card of a new session holds the current roster and brief
        // (`docs/design-m2.md`, section 7.1).
        let seen = ContextRevs {
            roster: room.roster_rev,
            brief: room.brief_rev,
            prompt: 0,
        };
        // The agents first, in the order of the spec, then the human. `all`
        // expands in this order.
        let mut members: Vec<Member> = spec
            .agents
            .into_iter()
            .map(|agent| {
                // An agent with a worktree works in it (PRD 8.7). The plan
                // runs no git: the supervisor makes the worktree at the start.
                let worktree = agent.worktree.then(|| {
                    plan(
                        &spec.repo_path,
                        &room.name,
                        &room.id,
                        &agent.name,
                        room.base_branch.as_deref(),
                    )
                });
                let worktree_path = worktree
                    .as_ref()
                    .map(|plan| plan.path.to_string_lossy().into_owned());
                // `docs/design-m3.md`, sections 3.3 and 7.1.
                let fields = agent_fields(&agent);
                Member {
                    id: MemberId::new_v7(),
                    room_id: room.id.clone(),
                    name: agent.name,
                    kind: MemberKind::Agent,
                    role: agent.role,
                    about: stored_about(&agent.about),
                    is_moderator: agent.is_moderator,
                    provider: Some(agent.provider),
                    model: agent.model,
                    effort: agent.effort,
                    prompt: agent.prompt,
                    permission_preset: Some(fields.permission_preset),
                    launch_env: LaunchEnv::Native,
                    cwd: Some(
                        worktree_path
                            .clone()
                            .unwrap_or_else(|| spec.repo_path.clone()),
                    ),
                    status: MemberStatus::new(MemberState::Starting),
                    joined_seq: 0,
                    removed_at: None,
                    worktree_path,
                    branch: worktree.map(|plan| plan.branch),
                    catch_up: CatchUp::default(),
                    seen,
                    context_policy: fields.context_policy,
                    compact_threshold: fields.compact_threshold,
                    prompt_rev: 0,
                    adopt_session: None,
                    replace_count: 0,
                    roster_at: 0,
                }
            })
            .collect();
        // M5 (`docs/design-m5.md`, section 13.2): the moderator row, after
        // the agents. `validate_create_room` refused a spec with no
        // moderator.
        if let Some(moderator) = spec.moderator {
            members.push(moderator_row(&room, moderator, seen));
        }
        members.push(Member {
            id: MemberId::new_v7(),
            room_id: room.id.clone(),
            name: HUMAN_MEMBER_NAME.to_owned(),
            kind: MemberKind::Human,
            role: String::new(),
            about: String::new(),
            is_moderator: false,
            provider: None,
            model: None,
            effort: None,
            prompt: String::new(),
            permission_preset: None,
            launch_env: LaunchEnv::Native,
            cwd: None,
            status: MemberStatus::new(MemberState::Idle),
            joined_seq: 0,
            removed_at: None,
            worktree_path: None,
            branch: None,
            catch_up: CatchUp::default(),
            seen,
            context_policy: ContextPolicy::default(),
            compact_threshold: DEFAULT_COMPACT_THRESHOLD,
            prompt_rev: 0,
            adopt_session: None,
            replace_count: 0,
            roster_at: 0,
        });

        self.writer.create_room(&room, &members).await?;
        tracing::info!(room = %room.id, agents = members.len() - 1, "the hub created a room");

        // A new room has no message, so nothing waits for the human.
        let summary = RoomSummary::from_room(&room, &members, 0);
        let snapshot = RoomSnapshot {
            room: summary.clone(),
            members: members
                .iter()
                .map(|member| MemberView::from_member(member, 0))
                .collect(),
        };
        let after = After {
            events: vec![UiEvent::RoomChanged(summary)],
            added: members
                .iter()
                .filter(|member| member.kind == MemberKind::Agent)
                .map(|member| member.id.clone())
                .collect(),
            ..After::default()
        };
        Ok((snapshot, after))
    }

    /// `Post`: the five steps of `docs/design.md`, section 4.1, with the
    /// guardrails of `docs/design-m2.md`, section 5.5.
    async fn post(
        &mut self,
        origin: PostOrigin,
        draft: &MessageDraft,
    ) -> Result<(PostReceipt, After), HubError> {
        let (room, sender, roster) = self.sender_of(origin).await?;
        // 1. Check. Rule 1 (closed room) is a reject here.
        let checked = validate_draft(draft, &room, &sender, &roster)?;
        // The duplicate send guardrail, after the check (PRD 7.5).
        let now = self.clock.now();
        let window = UnixMillis::from(room.settings.duplicate_window_secs) * 1000;
        if window > 0 {
            let recent = self
                .store
                .recent_messages_of(&room.id, &sender.id, now.saturating_sub(window))
                .await?;
            guardrails::check_duplicate(
                checked.body(),
                &checked.to(),
                &recent,
                &room.settings,
                now,
            )?;
        }
        // 2. Route by the rules of `docs/design-m5.md`, section 4.1, with the
        // active moderator of the room.
        let moderator_row = moderator_of(&roster);
        let moderator = moderator_row.map(|member| member.id.clone());
        let mut routing = route(&checked, moderator.as_ref())?;
        // M5 (section 5.1): the waiting limit and the refused resend, only
        // for a message of rule 6 or rule 7 (the gate).
        let gated = matches!(
            routing.routing_state,
            RoutingState::NeedsRouting | RoutingState::NeedsHuman
        );
        if gated {
            let waiting = self.store.waiting_of(&room.id, &sender.id).await?;
            guardrails::check_waiting(waiting.len(), &room.settings)?;
            let refused = self
                .store
                .refused_of(
                    &room.id,
                    &sender.id,
                    now.saturating_sub(REFUSED_RESEND_WINDOW),
                )
                .await?;
            guardrails::check_refused_resend(checked.body(), &checked.to(), &refused, now)?;
        }
        // The receipt of section 5.1, step 6: from the routing before the
        // depth cap changes it (a capped message does not wait).
        let wait = wait_reason(&routing, moderator_row);
        // 3. Depth.
        let depth = self.sender_depth(&sender).await?;
        // The depth cap (PRD 7.5), after rules 3 and 4: the message is
        // stored with no delivery.
        // `Some(cap)` only for a capped message: with no cap (issue #447),
        // no message is capped.
        let cap = room
            .settings
            .depth_cap
            .filter(|_| cap_applies(&routing) && guardrails::depth_capped(depth, &room.settings));
        let capped = cap.is_some();
        if capped {
            routing.recipients.clear();
            routing.routing_state = RoutingState::Capped;
        }
        let wait = wait.filter(|_| !capped);
        // M5: a new message in `needs_routing` changes the count `waiting` of
        // the room.
        let waiting_changed = routing.routing_state == RoutingState::NeedsRouting;
        let recipients = routing
            .recipients
            .iter()
            .map(|id| {
                roster
                    .iter()
                    .find(|member| member.id == *id)
                    .ok_or_else(|| HubError::MemberNotFound(id.clone()))
            })
            .collect::<Result<Vec<&Member>, HubError>>()?;
        // The human gets no delivery. `to_human` tells the sender that the
        // human got the message (`docs/design.md`, section 5.2).
        let to_human = checked.to_human();
        let mut pending = if recipients.is_empty() {
            HashMap::new()
        } else {
            self.pending_counts(&room.id).await?
        };
        // M5 (decision P3): a reply decides nothing. A new message in
        // `needs_human` or `needs_routing` sends the counts of the room, so it
        // needs the count of `needs_human`.
        let to_needs_human = routing.routing_state == RoutingState::NeedsHuman;
        let needs_human = if to_needs_human || waiting_changed {
            self.store.needs_human_count(&room.id).await?
        } else {
            0
        };

        // 4. Commit the message and its deliveries in one transaction.
        let draft = checked.into_new_message(&routing, depth);
        let message = self
            .writer
            .append_message(&draft, &routing.recipients)
            .await?;
        tracing::debug!(
            room = %message.room_id,
            seq = message.seq,
            from = %message.from,
            depth,
            deliveries = recipients.len(),
            "the hub committed a message"
        );

        // 5. Emit, wake, then answer (`Self::answer`).
        let mut after = After::default();
        after
            .events
            .push(UiEvent::MessageAppended(MessageView::from_message(
                &message,
                Vec::new(),
            )));
        if let Some(cap) = cap {
            let kind = RoomEventKind::DepthCapped {
                seq: message.seq,
                depth,
                cap,
            };
            if let Err(error) = self.room_event(&room.id, kind, &mut after).await {
                tracing::warn!(room = %room.id, seq = message.seq, %error, "cannot write the room event of the depth cap");
            }
        }
        for recipient in &recipients {
            let count = pending.entry(recipient.id.clone()).or_default();
            *count = count.saturating_add(1);
            after
                .events
                .push(UiEvent::MemberChanged(MemberView::from_member(
                    recipient, *count,
                )));
            after.wakes.push(recipient.id.clone());
        }
        after.urgents = urgent_recipients(&message, &recipients);
        if to_needs_human || waiting_changed {
            let mut row = room.clone();
            row.next_seq = message.seq.saturating_add(1);
            let count = if to_needs_human {
                needs_human.saturating_add(1)
            } else {
                needs_human
            };
            after.events.push(UiEvent::RoomChanged(
                self.summary(&row, &roster, count).await,
            ));
        }
        // The time limit of rule 6 (PRD 7.3).
        self.after_post(&room, &message);
        self.refresh_quiet(&room.id, &mut after).await;
        let receipt = PostReceipt {
            seq: message.seq,
            // M5 (`docs/design-m5.md`, section 7.1): a message that waits at
            // the gate has an empty `delivered_to`. Its gate delivery to the
            // moderator is not a delivery to a named member.
            delivered_to: if wait.is_some() {
                Vec::new()
            } else {
                recipients
                    .iter()
                    .map(|member| member.name.clone())
                    .collect()
            },
            to_human,
            notice_seq: None,
            waiting: wait,
        };
        Ok((receipt, after))
    }

    /// The depth of a new message of `sender` (PRD 7.1): from the messages
    /// of its open inputs. With no open input, from the input messages of
    /// its last delivery turn (issue #195).
    pub(super) async fn sender_depth(&self, sender: &Member) -> Result<u32, HubError> {
        let input_depths: Vec<u32> = match sender.kind {
            MemberKind::Human => Vec::new(),
            MemberKind::Agent | MemberKind::External => {
                let open: Vec<u32> = self
                    .store
                    .in_turn_deliveries(&sender.id)
                    .await?
                    .into_iter()
                    .map(|(_, message)| message.depth)
                    .collect();
                if open.is_empty() {
                    self.last_turn_depths
                        .get(&sender.id)
                        .copied()
                        .into_iter()
                        .collect()
                } else {
                    open
                }
            }
        };
        Ok(depth(sender, &input_depths))
    }

    /// `ClaimDeliveries`. When the caller dropped its reply before the
    /// answer, the deliveries go back to `pending` ([`Self::return_claim`]).
    /// No step that can fail comes between the commit of the claim and the
    /// answer, so an error answer always means that nothing was claimed. A
    /// claim adds nothing to `turns_used`: the finish of a turn that started
    /// counts it ([`Self::finish_inputs`]), so a dropped claim does not.
    async fn claim(&mut self, member: &MemberId, input: &InputId, reply: Reply<Claim>) {
        let result = self.claim_batch(member, input).await;
        self.answer_claim("claim_deliveries", member, input, reply, result)
            .await;
    }

    /// Answers a claim: `ClaimDeliveries`, and the urgent claim of M4
    /// (`docs/design-m4.md`, section 7.4). A batch whose caller dropped its
    /// reply goes back to `pending` ([`Self::return_claim`]).
    pub(super) async fn answer_claim(
        &mut self,
        command: &'static str,
        member: &MemberId,
        input: &InputId,
        reply: Reply<Claim>,
        result: Result<(Claim, Option<UiEvent>, After), HubError>,
    ) {
        match result {
            Ok((Claim::Batch(batch), Some(undo), after)) => {
                self.apply(after);
                if reply.send(Ok(Claim::Batch(batch))).is_err() {
                    self.return_claim(member, input, undo).await;
                }
            }
            Ok((claim, _, after)) => self.answer(command, reply, Ok((claim, after))),
            Err(error) => self.answer(command, reply, Err(error)),
        }
    }

    /// Claims the pending deliveries of the member, in the order of
    /// `docs/design-m2.md`, section 5.5: the room state, the budget, the
    /// turn rate, the concurrency, then the claim. Returns the answer and,
    /// for a batch, the `MemberChanged` event that shows the state before
    /// the claim, for [`Self::return_claim`].
    async fn claim_batch(
        &mut self,
        member: &MemberId,
        input: &InputId,
    ) -> Result<(Claim, Option<UiEvent>, After), HubError> {
        let recipient = self.member_row(member).await?;
        // A removed member gets nothing (`docs/design-m2.md`, section 5.7).
        if recipient.removed_at.is_some() {
            return Ok((Claim::Nothing, None, After::default()));
        }
        let room = self.room_row(&recipient.room_id).await?;
        // A `needs_routing` delivery whose message is decided does not reach
        // the moderator: it goes to `done` with no turn
        // (`docs/design-m2.md`, section 5.4). It runs before the gate, so
        // that the pending count of the gate leaves those rows out: a
        // moderator whose only deliveries are decided is not held, and does
        // not pause the room for the budget.
        let closed = if recipient.is_moderator {
            self.writer.close_decided(member).await?
        } else {
            0
        };
        let mut result = self.gate_and_claim(&recipient, &room, input, closed).await;
        // Issue 3.1: the messages of the human of an earlier version that the
        // claim converted (section 13.8). Only a committed claim has them.
        if let Ok((_, _, after)) = &mut result {
            self.after_converted(after).await;
        }
        // Closed deliveries can make the room quiet (review of PR #241), on
        // each path, also when a later step failed.
        if closed > 0 {
            match &mut result {
                Ok((_, _, after)) => self.refresh_quiet(&room.id, after).await,
                Err(_) => {
                    let mut after = After::default();
                    self.refresh_quiet(&room.id, &mut after).await;
                    self.apply(after);
                }
            }
        }
        result
    }

    /// The part of [`Self::claim_batch`] after `close_decided`: the gate,
    /// then the claim. `closed` is the count of deliveries that
    /// `close_decided` closed.
    async fn gate_and_claim(
        &mut self,
        recipient: &Member,
        room: &Room,
        input: &InputId,
        closed: u32,
    ) -> Result<(Claim, Option<UiEvent>, After), HubError> {
        let member = &recipient.id;
        // M5 (`docs/design-m5.md`, section 5.5): the pending count holds a
        // re-flagged gate delivery, a normal `pending` row.
        let pending = self.pending_of(recipient).await?;
        // The pending count changed: the UI shows the new count, also when
        // the claim then holds or takes nothing.
        let closed_event = (closed > 0)
            .then(|| UiEvent::MemberChanged(MemberView::from_member(recipient, pending)));
        let now = self.clock.now();
        // M5 (`docs/design-m5.md`, section 16): the slot of the moderator
        // holds no other member. The roster is read here one time, and the
        // claim below uses it.
        let roster = self.store.members(&room.id).await?;
        let moderator = (!recipient.is_moderator)
            .then_some(roster.as_slice())
            .and_then(moderator_of)
            .map(|row| row.id.clone());
        let facts = ClaimFacts {
            room_state: room.state,
            turns_used: room.turns_used,
            member_turn_starts: self
                .store
                .turn_starts(member, now.saturating_sub(guardrails::TURN_RATE_WINDOW))
                .await?,
            slots_taken: self.store.turn_slots(&room.id).await?,
            pending,
            // M5 (`docs/design-m5.md`, section 16): the own turn limit of the
            // moderator, and no slot for it.
            is_moderator: recipient.is_moderator,
            moderator,
            // The updater (`docs/design-updater.md`, section 7.1).
            update_hold: self.update_hold,
        };
        match guardrails::claim_gate(member, &facts, &room.settings, now) {
            ClaimGate::Open => {
                // The member waits no more, also when it passes before a
                // waiter that came first (another wake can come first).
                if let Some(waiters) = self.slot_waiters.get_mut(&room.id) {
                    waiters.retain(|waiter| waiter != member);
                }
            }
            ClaimGate::Hold(hold) => {
                let mut after = self.hold_claim(room, recipient, hold).await?;
                after.events.extend(closed_event);
                return Ok((Claim::Held(hold), None, after));
            }
            ClaimGate::PauseRoom => {
                let mut after = self.pause_for_budget(room).await?;
                after.events.extend(closed_event);
                let hold = Hold {
                    reason: HoldReason::RoomPaused,
                    until: None,
                };
                return Ok((Claim::Held(hold), None, after));
            }
        }
        let nothing = || {
            let after = After {
                events: closed_event.clone().into_iter().collect(),
                ..After::default()
            };
            Ok((Claim::Nothing, None, after))
        };
        // No `pending` delivery: the claim takes nothing.
        if pending == 0 {
            return nothing();
        }

        // The store claims nothing when the room is not `running`.
        let claimed = self.writer.claim_deliveries(member, input).await?;
        if claimed.is_empty() {
            return nothing();
        }
        tracing::debug!(member = %member, input = %input, deliveries = claimed.len(), "the hub claimed deliveries");
        let batch = self.build(recipient, room, &roster, input, &claimed);
        // M5: a re-flagged row is a normal `pending` row, and the pending
        // count holds it.
        let claimed_count = u32::try_from(claimed.len()).unwrap_or(u32::MAX);
        let after = After {
            events: vec![UiEvent::MemberChanged(MemberView::from_member(
                recipient,
                pending.saturating_sub(claimed_count),
            ))],
            ..After::default()
        };
        let undo = UiEvent::MemberChanged(MemberView::from_member(recipient, pending));
        Ok((Claim::Batch(batch), Some(undo), after))
    }

    /// A claim that a guardrail holds. A member that waits for a turn slot
    /// goes to the end of `slot_waiters`. The first hold of the turn rate
    /// adds the room event `TurnLimitHit`.
    async fn hold_claim(
        &mut self,
        room: &Room,
        member: &Member,
        hold: Hold,
    ) -> Result<After, HubError> {
        let mut after = After::default();
        match hold.reason {
            HoldReason::RoomBusy => {
                let waiters = self.slot_waiters.entry(room.id.clone()).or_default();
                if !waiters.contains(&member.id) {
                    waiters.push_back(member.id.clone());
                }
            }
            HoldReason::TurnLimit => {
                let first = member
                    .status
                    .hold
                    .is_none_or(|old| old.reason != HoldReason::TurnLimit);
                // M5 (`docs/design-m5.md`, section 16): the moderator has
                // its own limit. Issue #447: the gate gives no `TurnLimit`
                // hold with no limit, so `None` adds no event.
                let limit = if member.is_moderator {
                    room.settings.moderator_turns_per_hour
                } else {
                    room.settings.turns_per_agent_per_hour
                };
                if first && let Some(limit) = limit {
                    let kind = RoomEventKind::TurnLimitHit {
                        member: member.id.clone(),
                        limit,
                        until: hold.until.unwrap_or_default(),
                    };
                    self.room_event(&room.id, kind, &mut after).await?;
                }
            }
            // The updater (`docs/design-updater.md`, section 7.1): the hold
            // writes no room event and keeps no queue. The member waits for
            // the wake of "off", which goes to each active agent.
            HoldReason::AppUpdate => {}
            HoldReason::RoomPaused | HoldReason::RateLimited => {}
        }
        Ok(after)
    }

    /// The turn budget is used: the claim pauses the room
    /// (`PauseReason::TurnBudget`, room event `Paused`). The reads come
    /// before the commit of the pause, and no step after it can fail: a
    /// failed room event is logged. So the answer and `RoomChanged` always
    /// agree with the committed state.
    async fn pause_for_budget(&mut self, room: &Room) -> Result<After, HubError> {
        let mut after = After::default();
        if room.state != RoomState::Running {
            return Ok(after);
        }
        let members = self.store.members(&room.id).await?;
        let needs_human = self.store.needs_human_count(&room.id).await?;
        let paused = self
            .writer
            .set_room_state(&room.id, RoomState::Paused, Some(PauseReason::TurnBudget))
            .await?;
        // After the commit: no step that can fail.
        let kind = RoomEventKind::Paused {
            reason: PauseReason::TurnBudget,
        };
        if let Err(error) = self.room_event(&room.id, kind, &mut after).await {
            tracing::warn!(room = %room.id, %error, "cannot write the room event of the budget pause");
        }
        after.events.push(UiEvent::RoomChanged(
            self.summary(&paused, &members, needs_human).await,
        ));
        Ok(after)
    }

    /// Returns the deliveries of a claim whose caller is gone to `pending`,
    /// with no attempt counted. Then emits `undo` (the pending count is again
    /// the count before the claim) and wakes the member: if its actor still
    /// runs, it claims them again. If this write fails, the deliveries stay
    /// `in_turn` with the input of the actor, which must finish that input
    /// (`docs/design.md`, section 4.1).
    async fn return_claim(&mut self, member: &MemberId, input: &InputId, undo: UiEvent) {
        tracing::warn!(
            member = %member,
            input = %input,
            "the caller of a claim dropped its reply; the deliveries go back to pending"
        );
        self.input_revs.remove(input);
        let returned = self
            .writer
            .finish_inputs(
                member,
                std::slice::from_ref(input),
                None,
                InputOutcome::Retry {
                    count_attempt: false,
                },
            )
            .await;
        match returned {
            Ok(returned) => {
                self.events.emit(undo);
                if !returned.is_empty() {
                    self.link.wake(member.clone());
                    // The returned deliveries freed a turn slot.
                    let mut after = After::default();
                    if let Some(room) = returned.first().map(|delivery| delivery.room_id.clone()) {
                        self.wake_slot_waiters(&room, &mut after);
                    }
                    for waiter in after.wakes {
                        self.link.wake(waiter);
                    }
                }
            }
            // The UI already shows the claimed state.
            Err(error) => tracing::error!(
                member = %member,
                %error,
                "cannot return the deliveries of a dropped claim to pending"
            ),
        }
    }

    /// `FinishInputs`: the mapping of `docs/design.md`, section 4.1, then the
    /// re-flag of the moderator, the context revisions, each waiter of a turn
    /// slot and the quiet flag.
    async fn finish_inputs(
        &mut self,
        member: &MemberId,
        inputs: &[InputId],
        turn: Option<&TurnId>,
        outcome: InputOutcome,
    ) -> Result<((), After), HubError> {
        let row = self.member_row(member).await?;
        let mut pending = self.pending_of(&row).await?;
        // The messages of the open inputs, and the recipients that already
        // failed for them, for the `failedFor` of a new failure.
        let open = self.store.in_turn_deliveries(member).await?;
        let counted = outcome
            == InputOutcome::Retry {
                count_attempt: true,
            };
        // Each retry can fail a delivery: a counted one at its last
        // attempt, and each one of a removed member, with no attempt
        // (`docs/design-m2.md`, section 5.7).
        let retry = matches!(outcome, InputOutcome::Retry { .. });
        // The decisions of the same messages: the event of a failed delivery
        // keeps the decision line of its message (review of PR #241, P2-2).
        let (failed_before, decisions) = match (
            retry,
            open.iter().map(|(delivery, _)| delivery.seq).min(),
            open.iter().map(|(delivery, _)| delivery.seq).max(),
        ) {
            (true, Some(first), Some(last)) => (
                self.store
                    .failed_deliveries(&row.room_id, first, last)
                    .await?,
                self.store.decisions(&row.room_id, first, last).await?,
            ),
            _ => (Vec::new(), Vec::new()),
        };

        let changed = self
            .writer
            .finish_inputs(member, inputs, turn, outcome)
            .await?;
        // The agent got these messages: keep their depth for a later turn
        // with no input message.
        let got = outcome == InputOutcome::Done || counted;
        let turn_depth = open
            .iter()
            .filter(|(delivery, _)| {
                delivery
                    .input_id
                    .as_ref()
                    .is_some_and(|input| inputs.contains(input))
            })
            .map(|(_, message)| message.depth)
            .max();
        if got && let Some(depth) = turn_depth {
            self.last_turn_depths.insert(member.clone(), depth);
        }
        tracing::debug!(member = %member, ?outcome, deliveries = changed.len(), "the hub finished inputs");
        // The turn budget counts each delivery turn that started (PRD 7.5):
        // a finish with a turn ID. A batch that did not reach a turn (a
        // dropped claim, a member that left `idle`) finishes with no turn ID
        // and counts nothing. A finish that counts no attempt (a rate limit,
        // a stop) made no progress and counts nothing: its deliveries come
        // again, and the turn that gets them counts (`docs/design-m2.md`,
        // section 5.5). After the commit, an error is only logged.
        let counted_turn = turn.is_some() && got && !changed.is_empty();
        if counted_turn && let Err(error) = self.writer.add_turn_used(&row.room_id).await {
            tracing::warn!(room = %row.room_id, %error, "cannot count a turn of the room budget");
        }
        // M5 (`docs/design-m5.md`, section 16, "Room turn budget"): a counted
        // turn of the moderator also adds 1 to `moderator_turns`.
        if counted_turn
            && row.is_moderator
            && let Err(error) = self.writer.add_moderator_turn(&row.room_id).await
        {
            tracing::warn!(room = %row.room_id, %error, "cannot count a turn of the moderator");
        }

        // M5 (`docs/design-m5.md`, section 5.5): the store did the re-flag in
        // the transaction of the finish, and `after_finish` writes nothing: it
        // adds the events of the rows that the finish returned.
        let mut after = After::default();
        for delivery in &changed {
            match delivery.state {
                // A re-flagged row is a normal `pending` row.
                DeliveryState::Pending => {
                    pending = pending.saturating_add(1);
                }
                DeliveryState::Failed => {
                    let message = open.iter().find(|(open_delivery, _)| {
                        open_delivery.room_id == delivery.room_id
                            && open_delivery.seq == delivery.seq
                    });
                    if let Some((_, message)) = message {
                        let failed_for = failed_before
                            .iter()
                            .filter(|(seq, _)| *seq == delivery.seq)
                            .map(|(_, recipient)| recipient.clone())
                            .chain(std::iter::once(delivery.recipient.clone()))
                            .collect();
                        let decision = decisions
                            .iter()
                            .find(|decision| decision.seq == delivery.seq);
                        after.events.push(UiEvent::MessageAppended(
                            MessageView::from_message(message, failed_for).with_decision(decision),
                        ));
                    }
                    tracing::info!(
                        room = %delivery.room_id,
                        seq = delivery.seq,
                        member = %member,
                        "a delivery failed"
                    );
                }
                DeliveryState::InTurn | DeliveryState::Done => {}
            }
        }
        // After the events of the failed rows: a failed gate delivery sent its
        // message to `needs_human`, and the event of the new state must come
        // last (issue 2.1).
        self.after_finish(&row, &open, &changed, &mut after).await;
        if !changed.is_empty() {
            after
                .events
                .push(UiEvent::MemberChanged(MemberView::from_member(
                    &row, pending,
                )));
        }
        // After a retry the member can have deliveries to claim: the returned
        // ones, and the ones that came while its turn ran. M5 (section 5.5):
        // the hub also wakes the moderator after a re-flag.
        let reflagged_now = changed
            .iter()
            .any(|delivery| delivery.state == DeliveryState::Pending && delivery.reflagged);
        if (matches!(outcome, InputOutcome::Retry { .. }) && pending > 0) || reflagged_now {
            after.wakes.push(member.clone());
        }
        // M5: the counts of the room (`turnsUsed`, `moderatorTurns`) changed.
        if counted_turn {
            match self.room_summary_now(&row.room_id).await {
                Ok(summary) => after.events.push(UiEvent::RoomChanged(summary)),
                Err(error) => {
                    tracing::warn!(room = %row.room_id, %error, "cannot read the room for its turn counts");
                }
            }
        }

        // The revisions that the agent got (`docs/design-m2.md`, section 7.1).
        self.finish_revs(member, inputs, outcome).await;
        // A turn slot of the room can be free: each waiter claims again.
        if !changed.is_empty() {
            self.wake_slot_waiters(&row.room_id, &mut after);
        }
        self.refresh_quiet(&row.room_id, &mut after).await;
        Ok(((), after))
    }

    /// Wakes each member that waits for a turn slot of the room, and empties
    /// the queue (`docs/design-m2.md`, section 5.5). Call it at each step
    /// that can free a slot. Each woken member claims again: the gate runs
    /// again, and a member that still cannot run goes back to the queue. A
    /// wake of only the first waiter is lost when that member does not take
    /// the slot (another hold, or nothing to claim).
    pub(super) fn wake_slot_waiters(&mut self, room: &RoomId, after: &mut After) {
        if let Some(waiters) = self.slot_waiters.remove(room) {
            after.wakes.extend(waiters);
        }
    }

    /// `SetMemberStatus`: write the status, then show it. A change into or
    /// out of `needs_approval` changes the count of the room, so the room
    /// gets `RoomChanged` (`docs/design-m3.md`, section 4.2), as it does for
    /// the quiet flag.
    async fn set_member_status(
        &mut self,
        member: &MemberId,
        status: MemberStatus,
    ) -> Result<((), After), HubError> {
        let mut row = self.member_row(member).await?;
        let pending = self.pending_of(&row).await?;
        let approval_changed = (row.status.state == MemberState::NeedsApproval)
            != (status.state == MemberState::NeedsApproval);
        // Issue #500: the preset of the process can change
        // `RoomSummary::full_auto_ending`.
        let process_changed = row.status.process_preset != status.process_preset;
        self.writer
            .set_member_status(member, &status)
            .await
            .map_err(|error| match error {
                StoreError::NotFound(_) => HubError::MemberNotFound(member.clone()),
                other => HubError::Store(other),
            })?;
        row.status = status;
        let mut after = After {
            events: vec![UiEvent::MemberChanged(MemberView::from_member(
                &row, pending,
            ))],
            ..After::default()
        };
        self.refresh_quiet(&row.room_id, &mut after).await;
        let room_changed = after
            .events
            .iter()
            .any(|event| matches!(event, UiEvent::RoomChanged(_)));
        if (approval_changed || process_changed) && !room_changed {
            // A failure is logged: the count is a view, and the next change
            // sends it again.
            match self.room_summary_now(&row.room_id).await {
                Ok(summary) => after.events.push(UiEvent::RoomChanged(summary)),
                Err(error) => {
                    tracing::warn!(room = %row.room_id, %error, "cannot read the room for its approval count");
                }
            }
        }
        Ok(((), after))
    }

    /// The summary of a room as the store has it now.
    pub(super) async fn room_summary_now(&self, room: &RoomId) -> Result<RoomSummary, HubError> {
        let row = self.room_row(room).await?;
        let roster = self.store.members(room).await?;
        let needs_human = self.store.needs_human_count(room).await?;
        Ok(self.summary(&row, &roster, needs_human).await)
    }
}

#[cfg(test)]
mod tests {
    //! Tests of the hub task with the real store on a temporary database, a
    //! [`RecordingLink`] and a `RecordingSink`. They run on a multi-thread
    //! runtime. No test sleeps: the hub emits and signals before it answers,
    //! so a test that has the answer of a command sees its effects.

    use std::collections::BTreeMap;
    use std::sync::{Mutex, OnceLock, PoisonError};

    use super::*;
    use crate::events::RecordingSink;
    use crate::hub::{TurnBatch, TurnItem};
    use crate::model::{
        ALL_MEMBERS, Delivery, Effort, MemberError, MemberErrorKind, Message, MessageKind,
        NewAgent, ProviderId, RoutingState, Seq,
    };
    use crate::store::DATABASE_FILE;

    /// A call of the hub to the supervisor.
    #[derive(Debug, Clone, PartialEq, Eq)]
    enum Signal {
        Added(MemberId),
        Wake(MemberId),
        Stop(MemberId, bool),
        /// M4 (`docs/design-m4.md`, section 7.4).
        Urgent(MemberId),
    }

    type WakeCheck = Box<dyn Fn(&MemberId) + Send + Sync>;
    type EventCheck = Box<dyn Fn(&UiEvent) + Send + Sync>;

    /// A [`SupervisorLink`] that records each call. A test can also give a
    /// check that runs in `wake`, in the hub task.
    #[derive(Default)]
    struct RecordingLink {
        signals: Mutex<Vec<Signal>>,
        on_wake: OnceLock<WakeCheck>,
    }

    impl RecordingLink {
        fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Signal>> {
            self.signals.lock().unwrap_or_else(PoisonError::into_inner)
        }

        fn take(&self) -> Vec<Signal> {
            std::mem::take(&mut *self.lock())
        }

        /// The members that got a wake since the last `take`, in order.
        fn take_wakes(&self) -> Vec<MemberId> {
            self.take()
                .into_iter()
                .filter_map(|signal| match signal {
                    Signal::Wake(member) => Some(member),
                    Signal::Added(_) | Signal::Stop(..) | Signal::Urgent(_) => None,
                })
                .collect()
        }
    }

    impl SupervisorLink for RecordingLink {
        fn member_added(&self, member: MemberId) {
            self.lock().push(Signal::Added(member));
        }

        fn wake(&self, member: MemberId) {
            if let Some(check) = self.on_wake.get() {
                check(&member);
            }
            self.lock().push(Signal::Wake(member));
        }

        fn stop_member(&self, member: MemberId, end_session: bool) {
            self.lock().push(Signal::Stop(member, end_session));
        }

        fn urgent(&self, member: MemberId) {
            self.lock().push(Signal::Urgent(member));
        }
    }

    /// Runs a store read in a callback of the hub. The hub task calls the
    /// callback, so the read sees exactly what the hub committed before it.
    fn read_now<T>(read: impl std::future::Future<Output = T>) -> T {
        tokio::task::block_in_place(|| tokio::runtime::Handle::current().block_on(read))
    }

    /// M5: the name of the moderator of each room of [`Harness::spec`].
    const MODERATOR: &str = "moderator";

    use crate::hub::test_moderator;

    /// The real hub on a temporary database. The temporary directory is also
    /// the repository of each room.
    struct Harness {
        dir: tempfile::TempDir,
        store: Store,
        link: Arc<RecordingLink>,
        sink: Arc<RecordingSink>,
        events: Arc<dyn EventSink>,
        hub: HubHandle,
        task: Option<JoinHandle<HubWriter>>,
    }

    fn start(
        writer: HubWriter,
        store: &Store,
        link: &Arc<RecordingLink>,
        events: &Arc<dyn EventSink>,
    ) -> (HubHandle, JoinHandle<HubWriter>) {
        let (handle, rx) = HubHandle::channel(HUB_CHANNEL_CAPACITY);
        let hub = Hub::new(
            writer,
            store.clone(),
            Arc::clone(link) as Arc<dyn SupervisorLink>,
            Arc::clone(events),
            Arc::new(SystemClock),
        );
        (handle, tokio::spawn(hub.run(rx)))
    }

    impl Harness {
        async fn new() -> Self {
            let sink = Arc::new(RecordingSink::new());
            let events: Arc<dyn EventSink> = Arc::clone(&sink) as Arc<dyn EventSink>;
            Self::with_events(sink, events).await
        }

        async fn with_events(sink: Arc<RecordingSink>, events: Arc<dyn EventSink>) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let store = Store::open(&dir.path().join(DATABASE_FILE)).await.unwrap();
            let writer = store.take_hub_writer().unwrap();
            let link = Arc::new(RecordingLink::default());
            let (hub, task) = start(writer, &store, &link, &events);
            Self {
                dir,
                store,
                link,
                sink,
                events,
                hub,
                task: Some(task),
            }
        }

        /// Stops the hub and returns its writer.
        async fn stop(&mut self) -> HubWriter {
            self.hub.shutdown().await;
            let task = self.task.take().expect("the hub runs");
            task.await.unwrap()
        }

        /// Starts a new hub on the same database. The new hub knows only the
        /// rows. `recover` does not run.
        fn restart_with(&mut self, writer: HubWriter) {
            let (hub, task) = start(writer, &self.store, &self.link, &self.events);
            self.hub = hub;
            assert!(self.task.replace(task).is_none(), "the old hub stopped");
        }

        async fn restart(&mut self) {
            let writer = self.stop().await;
            self.restart_with(writer);
        }

        fn spec(&self, name: &str, agents: &[&str]) -> NewRoom {
            NewRoom {
                full_auto: false,
                name: name.to_owned(),
                brief: format!("the brief of {name}"),
                repo_path: self.repo(),
                agents: agents
                    .iter()
                    .map(|agent| NewAgent {
                        about: String::new(),
                        name: (*agent).to_owned(),
                        role: format!("the role of {agent}"),
                        provider: ProviderId::from("test-provider"),
                        model: None,
                        effort: Some(Effort::Low),
                        prompt: format!("the prompt of {agent}"),
                        is_moderator: false,
                        worktree: false,
                        permission_preset: crate::model::PermissionPreset::FullAuto,
                        context_policy: None,
                        compact_threshold: None,
                    })
                    .collect(),
                base_branch: None,
                settings: Default::default(),
                // M5 (`docs/design-m5.md`, section 13.1): each room has a
                // moderator.
                moderator: Some(test_moderator(MODERATOR)),
            }
        }

        fn repo(&self) -> String {
            self.dir.path().to_str().unwrap().to_owned()
        }

        /// Makes a room and forgets its events and signals.
        async fn room(&self, agents: &[&str]) -> Room {
            let snapshot = self
                .hub
                .create_room(self.spec("billing", agents))
                .await
                .unwrap();
            self.sink.take();
            self.link.take();
            self.store.room(&snapshot.room.id).await.unwrap().unwrap()
        }

        async fn id(&self, room: &Room, name: &str) -> MemberId {
            self.store
                .members(&room.id)
                .await
                .unwrap()
                .into_iter()
                .find(|member| member.name == name)
                .unwrap()
                .id
        }

        async fn name_of(&self, id: &MemberId) -> String {
            self.store.member(id).await.unwrap().unwrap().name
        }

        /// M5 (`docs/design-m5.md`, section 5.2): one turn of the moderator
        /// that allows each gate item of its claim, then finishes with
        /// `Done`. Returns the allowed `seq`s. A test of M1 to M4 that sends
        /// from an agent to an agent uses it, so that the message reaches its
        /// recipients.
        async fn allow_waiting(&self, room: &Room, input: &str) -> Vec<Seq> {
            let moderator = self.id(room, MODERATOR).await;
            let Some(batch) = self.claim(room, MODERATOR, input).await else {
                return Vec::new();
            };
            let mut allowed = Vec::new();
            for item in &batch.items {
                if matches!(item.routing, crate::hub::ItemRouting::Waits { .. }) {
                    self.hub
                        .decide(
                            PostOrigin::Member(moderator.clone()),
                            room.id.clone(),
                            item.seq,
                            crate::model::DecisionDraft::Allow,
                        )
                        .await
                        .unwrap();
                    allowed.push(item.seq);
                }
            }
            self.finish(room, MODERATOR, input, InputOutcome::Done)
                .await;
            allowed
        }

        async fn human_post(
            &self,
            room: &Room,
            draft: MessageDraft,
        ) -> Result<PostReceipt, HubError> {
            self.hub
                .post(
                    PostOrigin::Human {
                        room: room.id.clone(),
                    },
                    draft,
                )
                .await
        }

        async fn agent_post(
            &self,
            room: &Room,
            from: &str,
            draft: MessageDraft,
        ) -> Result<PostReceipt, HubError> {
            let id = self.id(room, from).await;
            self.hub.post(PostOrigin::Member(id), draft).await
        }

        /// A claim. `None` for `Claim::Nothing`; a test of M1 gets no hold.
        async fn claim(&self, room: &Room, name: &str, input: &str) -> Option<TurnBatch> {
            let id = self.id(room, name).await;
            match self
                .hub
                .claim_deliveries(id, InputId::from(input))
                .await
                .unwrap()
            {
                Claim::Batch(batch) => Some(batch),
                Claim::Nothing => None,
                Claim::Held(hold) => panic!("an M1 claim is not held: {hold:?}"),
            }
        }

        async fn finish(&self, room: &Room, name: &str, input: &str, outcome: InputOutcome) {
            let id = self.id(room, name).await;
            self.hub
                .finish_inputs(
                    id,
                    vec![InputId::from(input)],
                    Some(TurnId::from(format!("turn-{input}"))),
                    outcome,
                )
                .await
                .unwrap();
        }

        async fn message(&self, room: &Room, seq: Seq) -> Message {
            let mut messages = self
                .store
                .messages(&room.id, Some(seq - 1), 1, None)
                .await
                .unwrap();
            assert_eq!(messages.len(), 1, "message {seq} is in the store");
            messages.remove(0)
        }

        async fn all_messages(&self, room: &Room) -> Vec<Message> {
            self.store
                .messages(&room.id, Some(0), 1000, None)
                .await
                .unwrap()
        }

        /// The deliveries of a message by recipient name.
        async fn deliveries(&self, room: &Room, seq: Seq) -> BTreeMap<String, Delivery> {
            let mut by_name = BTreeMap::new();
            for delivery in self.store.deliveries(&room.id, seq).await.unwrap() {
                by_name.insert(self.name_of(&delivery.recipient).await, delivery);
            }
            by_name
        }

        /// The `MemberChanged` events since the last `take`, as (name,
        /// pending count).
        fn take_member_changes(&self) -> Vec<(String, u32)> {
            self.sink
                .take()
                .into_iter()
                .filter_map(|event| match event {
                    UiEvent::MemberChanged(view) => Some((view.name, view.pending_deliveries)),
                    _ => None,
                })
                .collect()
        }
    }

    fn draft(to: &[&str], body: &str) -> MessageDraft {
        MessageDraft {
            to: to.iter().map(|name| (*name).to_owned()).collect(),
            body: body.to_owned(),
            kind: None,
            reply_to: None,
            urgent: false,
        }
    }

    fn draft_of_kind(to: &[&str], kind: MessageKind) -> MessageDraft {
        MessageDraft {
            kind: Some(kind),
            ..draft(to, "status")
        }
    }

    fn retry(count_attempt: bool) -> InputOutcome {
        InputOutcome::Retry { count_attempt }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn create_room_writes_the_room_the_human_and_the_agents() {
        let h = Harness::new().await;
        let snapshot = h
            .hub
            .create_room(h.spec("billing", &["impl", "reviewer"]))
            .await
            .unwrap();

        let room = h.store.room(&snapshot.room.id).await.unwrap().unwrap();
        assert_eq!(room.name, "billing");
        assert_eq!(room.brief, "the brief of billing");
        assert_eq!(room.state, RoomState::Running);
        assert_eq!(room.next_seq, 1);
        assert_eq!(room.repo_path, Some(h.repo()));
        let members = h.store.members(&room.id).await.unwrap();
        assert_eq!(snapshot.room, RoomSummary::from_room(&room, &members, 0));
        let names: Vec<&str> = members.iter().map(|member| member.name.as_str()).collect();
        // M5: the moderator row comes after the agents of the spec.
        assert_eq!(names, ["impl", "reviewer", MODERATOR, HUMAN_MEMBER_NAME]);
        assert!(members[2].is_moderator);
        for agent in &members[..2] {
            assert_eq!(agent.kind, MemberKind::Agent);
            assert_eq!(agent.room_id, room.id);
            assert_eq!(agent.provider, Some(ProviderId::from("test-provider")));
            assert_eq!(
                agent.permission_preset,
                Some(crate::model::PermissionPreset::FullAuto)
            );
            assert_eq!(agent.launch_env, LaunchEnv::Native);
            assert_eq!(agent.cwd, Some(h.repo()));
            assert_eq!(agent.status, MemberStatus::new(MemberState::Starting));
            assert_eq!(agent.effort, Some(Effort::Low));
            assert_eq!(agent.prompt, format!("the prompt of {}", agent.name));
            assert_eq!(agent.role, format!("the role of {}", agent.name));
            assert!(!agent.is_moderator);
        }
        let human = &members[3];
        assert_eq!(human.kind, MemberKind::Human);
        assert_eq!(human.provider, None);
        assert_eq!(human.permission_preset, None);
        assert_eq!(human.cwd, None);

        let views: Vec<MemberView> = members
            .iter()
            .map(|member| MemberView::from_member(member, 0))
            .collect();
        assert_eq!(snapshot.members, views);
        assert_eq!(
            h.sink.take(),
            [UiEvent::RoomChanged(RoomSummary::from_room(
                &room, &members, 0
            ))]
        );
        assert_eq!(
            h.link.take(),
            [
                Signal::Added(members[0].id.clone()),
                Signal::Added(members[1].id.clone()),
                Signal::Added(members[2].id.clone())
            ]
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn create_room_refuses_a_spec_that_is_not_valid_and_writes_nothing() {
        let h = Harness::new().await;
        h.room(&["impl"]).await;
        // The unique check ignores the case.
        let error = h
            .hub
            .create_room(h.spec("BILLING", &["impl"]))
            .await
            .unwrap_err();
        assert!(matches!(error, HubError::InvalidRoom(_)), "{error:?}");
        let error = h
            .hub
            .create_room(h.spec("other", &["human"]))
            .await
            .unwrap_err();
        assert!(matches!(error, HubError::InvalidRoom(_)), "{error:?}");
        assert_eq!(h.store.rooms().await.unwrap().len(), 1);
        assert!(h.sink.take().is_empty());
        assert!(h.link.take().is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn rule_1_a_post_to_a_closed_room_gives_room_closed_and_writes_nothing() {
        let mut h = Harness::new().await;
        let room = h.room(&["impl", "reviewer"]).await;
        h.human_post(&room, draft(&["impl"], "first"))
            .await
            .unwrap();

        let mut writer = h.stop().await;
        writer
            .set_room_state(&room.id, RoomState::Closed, None)
            .await
            .unwrap();
        h.restart_with(writer);
        h.sink.take();
        h.link.take();

        let error = h
            .human_post(&room, draft(&["impl"], "second"))
            .await
            .unwrap_err();
        assert!(matches!(error, HubError::RoomClosed), "{error:?}");
        let error = h
            .agent_post(&room, "impl", draft(&["reviewer"], "third"))
            .await
            .unwrap_err();
        assert!(matches!(error, HubError::RoomClosed), "{error:?}");

        assert_eq!(h.all_messages(&room).await.len(), 1);
        assert_eq!(h.store.room(&room.id).await.unwrap().unwrap().next_seq, 2);
        // A closed room also gives no turn: the claim answers `None`, and the
        // delivery stays `pending`.
        assert_eq!(h.claim(&room, "impl", "i1").await, None);
        assert_eq!(
            h.deliveries(&room, 1).await["impl"].state,
            DeliveryState::Pending
        );
        assert!(h.sink.take().is_empty());
        assert!(h.link.take().is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn rule_2_an_fyi_is_stored_only_with_no_delivery_and_no_wake() {
        let h = Harness::new().await;
        let room = h.room(&["impl", "reviewer"]).await;
        let impl_id = h.id(&room, "impl").await;

        let receipt = h
            .human_post(&room, draft_of_kind(&["impl"], MessageKind::Fyi))
            .await
            .unwrap();
        assert_eq!(receipt.seq, 1);
        assert!(receipt.delivered_to.is_empty());
        let message = h.message(&room, 1).await;
        assert_eq!(message.routing_state, RoutingState::StoredOnly);
        assert_eq!(message.kind, MessageKind::Fyi);
        assert_eq!(message.to, [impl_id]);

        let receipt = h
            .agent_post(&room, "reviewer", draft_of_kind(&[], MessageKind::Fyi))
            .await
            .unwrap();
        assert_eq!(receipt.seq, 2);
        assert_eq!(
            h.message(&room, 2).await.routing_state,
            RoutingState::StoredOnly
        );

        assert!(h.deliveries(&room, 1).await.is_empty());
        assert!(h.deliveries(&room, 2).await.is_empty());
        assert!(h.link.take().is_empty());
        let events = h.sink.take();
        assert_eq!(events.len(), 2);
        assert!(
            events
                .iter()
                .all(|event| matches!(event, UiEvent::MessageAppended(_)))
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn rule_3_each_named_agent_gets_one_delivery_and_one_wake() {
        let h = Harness::new().await;
        let room = h.room(&["impl", "reviewer", "tester"]).await;
        let id = |name: &'static str| h.id(&room, name);
        let (impl_id, reviewer, tester) =
            (id("impl").await, id("reviewer").await, id("tester").await);
        let moderator = id(MODERATOR).await;

        // Two named agents.
        let receipt = h
            .human_post(&room, draft(&["impl", "@reviewer"], "review this"))
            .await
            .unwrap();
        assert_eq!(receipt.delivered_to, ["impl", "reviewer"]);
        assert!(!receipt.to_human);
        let deliveries = h.deliveries(&room, receipt.seq).await;
        assert_eq!(deliveries.keys().collect::<Vec<_>>(), ["impl", "reviewer"]);
        assert!(
            deliveries
                .values()
                .all(|delivery| delivery.state == DeliveryState::Pending && delivery.attempts == 0)
        );
        assert_eq!(h.link.take_wakes(), [impl_id.clone(), reviewer.clone()]);
        assert_eq!(
            h.message(&room, receipt.seq).await.routing_state,
            RoutingState::Addressed
        );

        // `all` from the human expands to each agent, in roster order. M5:
        // the moderator is an agent of the room.
        let receipt = h
            .human_post(&room, draft(&[ALL_MEMBERS], "to everyone"))
            .await
            .unwrap();
        assert_eq!(
            receipt.delivered_to,
            ["impl", "reviewer", "tester", MODERATOR]
        );
        assert!(!receipt.to_human, "all expands to the agents only");
        assert_eq!(
            h.message(&room, receipt.seq).await.to,
            [
                impl_id.clone(),
                reviewer.clone(),
                tester.clone(),
                moderator.clone()
            ]
        );
        assert_eq!(h.deliveries(&room, receipt.seq).await.len(), 4);
        assert_eq!(
            h.link.take_wakes(),
            [
                impl_id.clone(),
                reviewer.clone(),
                tester.clone(),
                moderator.clone()
            ]
        );
        // The moderator reads its delivery, so that its next claim holds only
        // the gate items below.
        h.claim(&room, MODERATOR, "m0").await.unwrap();
        h.finish(&room, MODERATOR, "m0", InputOutcome::Done).await;
        h.link.take();

        // The sender gets no delivery of its own message. M5
        // (`docs/design-m5.md`, section 4.1, rule 6): a message of an agent
        // for agents waits at the gate, and the allow of the moderator
        // delivers it.
        let receipt = h
            .agent_post(
                &room,
                "impl",
                draft(&["impl", "reviewer", "tester"], "done"),
            )
            .await
            .unwrap();
        assert!(receipt.delivered_to.is_empty());
        assert_eq!(h.link.take_wakes(), std::slice::from_ref(&moderator));
        assert_eq!(h.allow_waiting(&room, "m1").await, [receipt.seq]);
        assert_eq!(
            h.deliveries(&room, receipt.seq)
                .await
                .keys()
                .collect::<Vec<_>>(),
            [MODERATOR, "reviewer", "tester"]
        );
        assert_eq!(h.link.take_wakes(), [reviewer, tester]);

        // The human is a valid name, and gets no delivery and no wake.
        let receipt = h
            .agent_post(&room, "impl", draft(&[HUMAN_MEMBER_NAME], "a question"))
            .await
            .unwrap();
        assert!(receipt.delivered_to.is_empty());
        assert!(receipt.to_human);
        let message = h.message(&room, receipt.seq).await;
        assert_eq!(message.routing_state, RoutingState::Addressed);
        assert_eq!(message.to, [h.id(&room, HUMAN_MEMBER_NAME).await]);
        assert!(h.deliveries(&room, receipt.seq).await.is_empty());
        assert!(h.link.take().is_empty());

        // The human and an agent: the human got it, and the agent gets one
        // delivery after the allow of the moderator (M5, rule 6).
        let receipt = h
            .agent_post(
                &room,
                "impl",
                draft(&["reviewer", HUMAN_MEMBER_NAME], "both"),
            )
            .await
            .unwrap();
        assert!(receipt.delivered_to.is_empty());
        assert!(receipt.to_human);
        assert_eq!(h.allow_waiting(&room, "m2").await, [receipt.seq]);
        assert_eq!(
            h.deliveries(&room, receipt.seq)
                .await
                .keys()
                .collect::<Vec<_>>(),
            [MODERATOR, "reviewer"]
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_refused_post_writes_nothing_and_the_seq_does_not_move() {
        let h = Harness::new().await;
        let room = h.room(&["impl", "reviewer"]).await;
        let cases = [
            draft(&["nobody"], "x"),
            draft(&["impl"], ""),
            draft(&["impl"], "a\u{0}b"),
            MessageDraft {
                reply_to: Some(1),
                ..draft(&["impl"], "x")
            },
        ];
        for case in cases {
            assert!(h.human_post(&room, case).await.is_err());
        }
        let error = h
            .agent_post(&room, "impl", draft(&[ALL_MEMBERS], "x"))
            .await
            .unwrap_err();
        assert!(matches!(error, HubError::AllNotAllowed), "{error:?}");
        let error = h
            .hub
            .post(
                PostOrigin::Member(MemberId::from("nobody")),
                draft(&["impl"], "x"),
            )
            .await
            .unwrap_err();
        assert!(matches!(error, HubError::MemberNotFound(_)), "{error:?}");
        let error = h
            .hub
            .post(
                PostOrigin::Human {
                    room: RoomId::from("nowhere"),
                },
                draft(&["impl"], "x"),
            )
            .await
            .unwrap_err();
        assert!(matches!(error, HubError::RoomNotFound(_)), "{error:?}");

        assert!(h.all_messages(&room).await.is_empty());
        assert!(h.sink.take().is_empty());
        assert!(h.link.take().is_empty());
        assert_eq!(
            h.human_post(&room, draft(&["impl"], "ok"))
                .await
                .unwrap()
                .seq,
            1
        );
    }

    /// An [`EventSink`] that runs a check in `emit`, in the hub task, and
    /// then records the event.
    struct CheckingSink {
        inner: Arc<RecordingSink>,
        check: OnceLock<EventCheck>,
    }

    impl EventSink for CheckingSink {
        fn emit(&self, event: UiEvent) {
            if let Some(check) = self.check.get() {
                check(&event);
            }
            self.inner.emit(event);
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn the_message_is_committed_before_the_wake_and_before_the_events() {
        let sink = Arc::new(RecordingSink::new());
        let checking = Arc::new(CheckingSink {
            inner: Arc::clone(&sink),
            check: OnceLock::new(),
        });
        let h = Harness::with_events(sink, Arc::clone(&checking) as Arc<dyn EventSink>).await;
        let room = h.room(&["impl", "reviewer"]).await;

        // Each callback reads the store at the moment of the call.
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        {
            let (store, seen) = (h.store.clone(), Arc::clone(&seen));
            let room_id = room.id.clone();
            let check = move |member: &MemberId| {
                let last = read_now(store.messages(&room_id, None, 1, None)).unwrap();
                let last = last.last().map(|message| message.seq).unwrap_or(0);
                let deliveries = read_now(store.deliveries(&room_id, last)).unwrap();
                let pending = deliveries.iter().any(|delivery| {
                    delivery.recipient == *member && delivery.state == DeliveryState::Pending
                });
                seen.lock().unwrap().push(format!("wake {last} {pending}"));
            };
            assert!(h.link.on_wake.set(Box::new(check)).is_ok());
        }
        {
            let (store, seen) = (h.store.clone(), Arc::clone(&seen));
            let check = move |event: &UiEvent| match event {
                UiEvent::MessageAppended(view) => {
                    let stored =
                        read_now(store.messages(&view.room_id, Some(view.seq - 1), 1, None))
                            .unwrap();
                    let same = stored.len() == 1
                        && MessageView::from_message(&stored[0], Vec::new()) == *view;
                    seen.lock()
                        .unwrap()
                        .push(format!("appended {} {same}", view.seq));
                }
                UiEvent::MemberChanged(view) => {
                    let counts = read_now(store.pending_counts(&view.room_id)).unwrap();
                    let stored = counts
                        .iter()
                        .find(|(id, _)| *id == view.id)
                        .map_or(0, |(_, count)| *count);
                    seen.lock().unwrap().push(format!(
                        "member {} {}",
                        view.pending_deliveries,
                        stored == view.pending_deliveries
                    ));
                }
                _ => {}
            };
            assert!(checking.check.set(Box::new(check)).is_ok());
        }

        h.human_post(&room, draft(&["impl", "reviewer"], "one"))
            .await
            .unwrap();
        // M5 (`docs/design-m5.md`, section 4.1, rule 6): the message of an
        // agent for an agent is a gate delivery to the moderator, whose
        // pending count goes from 0 to 1.
        h.agent_post(&room, "impl", draft(&["reviewer"], "two"))
            .await
            .unwrap();

        assert_eq!(
            *seen.lock().unwrap(),
            [
                "appended 1 true",
                "member 1 true",
                "member 1 true",
                "wake 1 true",
                "wake 1 true",
                "appended 2 true",
                "member 1 true",
                "wake 2 true",
            ]
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn seq_has_no_gap_over_50_posts_from_3_senders_at_the_same_time() {
        let h = Harness::new().await;
        let room = h.room(&["impl", "reviewer"]).await;
        let senders = [
            (
                PostOrigin::Human {
                    room: room.id.clone(),
                },
                "impl",
                17,
            ),
            // M5: the agents send to the moderator (rule 5 of
            // `docs/design-m5.md`, section 4.1), so that no post waits at
            // the gate and the waiting limit holds none.
            (PostOrigin::Member(h.id(&room, "impl").await), MODERATOR, 17),
            (
                PostOrigin::Member(h.id(&room, "reviewer").await),
                MODERATOR,
                16,
            ),
        ];
        let start = Arc::new(tokio::sync::Barrier::new(senders.len()));
        let tasks: Vec<_> = senders
            .into_iter()
            .map(|(origin, to, count)| {
                let (hub, start) = (h.hub.clone(), Arc::clone(&start));
                tokio::spawn(async move {
                    start.wait().await;
                    let mut seqs = Vec::new();
                    for n in 0..count {
                        let receipt = hub
                            .post(origin.clone(), draft(&[to], &format!("post {n}")))
                            .await
                            .unwrap();
                        seqs.push(receipt.seq);
                    }
                    seqs
                })
            })
            .collect();
        let mut all = Vec::new();
        for task in tasks {
            let seqs = task.await.unwrap();
            // The posts of one sender keep their order.
            assert!(seqs.windows(2).all(|pair| pair[0] < pair[1]), "{seqs:?}");
            all.extend(seqs);
        }
        all.sort_unstable();
        let expected: Vec<Seq> = (1..=50).collect();
        assert_eq!(all, expected);

        let stored: Vec<Seq> = h
            .all_messages(&room)
            .await
            .iter()
            .map(|message| message.seq)
            .collect();
        assert_eq!(stored, expected);
        assert_eq!(h.store.room(&room.id).await.unwrap().unwrap().next_seq, 51);
        // The events of new messages come in `seq` order.
        let appended: Vec<Seq> = h
            .sink
            .take()
            .into_iter()
            .filter_map(|event| match event {
                UiEvent::MessageAppended(view) => Some(view.seq),
                _ => None,
            })
            .collect();
        assert_eq!(appended, expected);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn depth_comes_from_the_open_inputs_of_the_sender_also_after_a_restart() {
        let mut h = Harness::new().await;
        let room = h.room(&["impl", "reviewer", "tester"]).await;

        // A human message has depth 0.
        let seq = h
            .human_post(&room, draft(&["reviewer"], "a"))
            .await
            .unwrap()
            .seq;
        assert_eq!(h.message(&room, seq).await.depth, 0);
        // A chain makes a message of depth 2 for impl.
        h.claim(&room, "reviewer", "r1").await.unwrap();
        let seq = h
            .agent_post(&room, "reviewer", draft(&["tester"], "b"))
            .await
            .unwrap()
            .seq;
        assert_eq!(h.message(&room, seq).await.depth, 1);
        // M5: the moderator allows each message of an agent for an agent.
        h.allow_waiting(&room, "m1").await;
        h.claim(&room, "tester", "t1").await.unwrap();
        let seq = h
            .agent_post(&room, "tester", draft(&["impl"], "c"))
            .await
            .unwrap()
            .seq;
        assert_eq!(h.message(&room, seq).await.depth, 2);
        h.allow_waiting(&room, "m2").await;
        h.human_post(&room, draft(&["impl"], "d")).await.unwrap();

        // impl takes the inputs with the depths 2 and 0 in one turn.
        let batch = h.claim(&room, "impl", "i1").await.unwrap();
        let depths: Vec<u32> = {
            let mut depths = Vec::new();
            for item in &batch.items {
                depths.push(h.message(&room, item.seq).await.depth);
            }
            depths
        };
        assert_eq!(depths, [2, 0]);
        let seq = h
            .agent_post(&room, "impl", draft(&["reviewer"], "e"))
            .await
            .unwrap()
            .seq;
        assert_eq!(h.message(&room, seq).await.depth, 3);

        // An agent with no open input sends at the depth of its last
        // delivery turn (PRD 7.1, issue #195): the input of t1 had depth 1.
        h.finish(&room, "tester", "t1", InputOutcome::Done).await;
        let seq = h
            .agent_post(&room, "tester", draft(&["impl"], "f"))
            .await
            .unwrap()
            .seq;
        assert_eq!(h.message(&room, seq).await.depth, 2);

        // A new hub reads the open inputs from the store.
        h.restart().await;
        let impl_id = h.id(&room, "impl").await;
        let open: Vec<u32> = h
            .store
            .in_turn_deliveries(&impl_id)
            .await
            .unwrap()
            .iter()
            .map(|(_, message)| message.depth)
            .collect();
        assert_eq!(open, [2, 0]);
        let seq = h
            .agent_post(&room, "impl", draft(&["reviewer"], "g"))
            .await
            .unwrap()
            .seq;
        assert_eq!(h.message(&room, seq).await.depth, 3);
    }

    /// PRD 7.1 and issue #195: a message from a turn with no input message
    /// (the first turn, or a turn that the CLI started by itself) has depth
    /// 1 before the first delivery turn of the agent, and the depth of its
    /// last delivery turn after it. A retry with no attempt is no delivery
    /// turn: the agent did not get the messages.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_turn_with_no_input_takes_the_depth_of_the_last_delivery_turn() {
        let h = Harness::new().await;
        let room = h.room(&["impl", "reviewer"]).await;
        let post = async |name: &str, body: &str| {
            let seq = h
                .agent_post(&room, name, draft(&["reviewer"], body))
                .await
                .unwrap()
                .seq;
            h.message(&room, seq).await.depth
        };
        // No delivery turn yet: depth 1.
        assert_eq!(post("impl", "first turn").await, 1);
        // M5: the moderator allows each message of an agent for an agent.
        h.allow_waiting(&room, "m1").await;
        // A chain to depth 3 for impl.
        h.claim(&room, "reviewer", "r1").await.unwrap();
        h.agent_post(&room, "reviewer", draft(&["impl"], "d2"))
            .await
            .unwrap();
        h.finish(&room, "reviewer", "r1", InputOutcome::Done).await;
        h.allow_waiting(&room, "m2").await;
        h.claim(&room, "impl", "i1").await.unwrap();
        // A retry with no attempt keeps depth 1.
        h.finish(&room, "impl", "i1", retry(false)).await;
        assert_eq!(post("impl", "after a returned batch").await, 1);
        h.claim(&room, "impl", "i2").await.unwrap();
        h.finish(&room, "impl", "i2", InputOutcome::Done).await;
        // The input of i2 had depth 2, so a turn of the CLI sends at 3.
        assert_eq!(post("impl", "turn of the CLI").await, 3);
        // An open input wins over the last delivery turn.
        h.human_post(&room, draft(&["impl"], "h")).await.unwrap();
        h.claim(&room, "impl", "i3").await.unwrap();
        assert_eq!(post("impl", "in a delivery turn").await, 1);
        // A counted retry is a delivery turn: the agent got the message.
        h.finish(&room, "impl", "i3", retry(true)).await;
        assert_eq!(post("impl", "after a failed turn").await, 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_claim_builds_the_turn_batch_in_seq_order() {
        let h = Harness::new().await;
        let room = h.room(&["impl", "reviewer"]).await;
        h.human_post(&room, draft(&["impl"], "first"))
            .await
            .unwrap();
        h.agent_post(
            &room,
            "reviewer",
            MessageDraft {
                kind: Some(MessageKind::Result),
                reply_to: Some(1),
                ..draft(&["impl"], "second")
            },
        )
        .await
        .unwrap();
        // M5: the moderator allows the message of the agent.
        h.allow_waiting(&room, "m1").await;
        let batch = h.claim(&room, "impl", "i1").await.unwrap();
        assert_eq!(
            batch,
            TurnBatch {
                room_name: "billing".into(),
                recipient_name: "impl".into(),
                items: vec![
                    TurnItem {
                        seq: 1,
                        from_name: HUMAN_MEMBER_NAME.into(),
                        from_kind: MemberKind::Human,
                        kind: MessageKind::Message,
                        reply_to: None,
                        body: "first".into(),
                        routing: Default::default(),
                    },
                    TurnItem {
                        seq: 2,
                        from_name: "reviewer".into(),
                        from_kind: MemberKind::Agent,
                        kind: MessageKind::Result,
                        reply_to: Some(1),
                        body: "second".into(),
                        routing: Default::default(),
                    },
                ],
                roster: None,
                brief: None,
                needs_routing: 0,
                you: None,
            }
        );
        // Nothing more is pending.
        assert_eq!(h.claim(&room, "impl", "i2").await, None);
        let error = h
            .hub
            .claim_deliveries(MemberId::from("nobody"), InputId::from("i3"))
            .await
            .unwrap_err();
        assert!(matches!(error, HubError::MemberNotFound(_)), "{error:?}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn the_delivery_lifecycle_follows_the_outcome_of_the_turn() {
        let h = Harness::new().await;
        let room = h.room(&["impl"]).await;
        let impl_id = h.id(&room, "impl").await;

        // Claim, then done.
        h.human_post(&room, draft(&["impl"], "one")).await.unwrap();
        h.claim(&room, "impl", "i1").await.unwrap();
        let delivery = &h.deliveries(&room, 1).await["impl"];
        assert_eq!(delivery.state, DeliveryState::InTurn);
        assert_eq!(delivery.input_id, Some(InputId::from("i1")));
        h.link.take();
        h.finish(&room, "impl", "i1", InputOutcome::Done).await;
        let delivery = &h.deliveries(&room, 1).await["impl"];
        assert_eq!(delivery.state, DeliveryState::Done);
        assert_eq!(delivery.turn_id, Some(TurnId::from("turn-i1")));
        assert!(h.link.take().is_empty(), "no wake after done");

        // A counted retry returns the delivery to pending and wakes. The
        // third one makes it failed.
        h.human_post(&room, draft(&["impl"], "two")).await.unwrap();
        for (attempt, input) in [(1, "i2"), (2, "i3")] {
            h.claim(&room, "impl", input).await.unwrap();
            h.link.take();
            h.sink.take();
            h.finish(&room, "impl", input, retry(true)).await;
            let delivery = &h.deliveries(&room, 2).await["impl"];
            assert_eq!(delivery.state, DeliveryState::Pending);
            assert_eq!(delivery.attempts, attempt);
            assert_eq!(delivery.input_id, None);
            assert_eq!(h.link.take_wakes(), std::slice::from_ref(&impl_id));
            assert!(
                !h.sink
                    .take()
                    .iter()
                    .any(|event| matches!(event, UiEvent::MessageAppended(_)))
            );
        }
        h.claim(&room, "impl", "i4").await.unwrap();
        h.link.take();
        h.sink.take();
        h.finish(&room, "impl", "i4", retry(true)).await;
        let delivery = &h.deliveries(&room, 2).await["impl"];
        assert_eq!(delivery.state, DeliveryState::Failed);
        assert_eq!(delivery.attempts, 3);
        assert!(h.link.take().is_empty(), "nothing is pending, so no wake");
        let appended: Vec<MessageView> = h
            .sink
            .take()
            .into_iter()
            .filter_map(|event| match event {
                UiEvent::MessageAppended(view) => Some(view),
                _ => None,
            })
            .collect();
        let message = h.message(&room, 2).await;
        assert_eq!(
            appended,
            [MessageView::from_message(&message, vec![impl_id.clone()])]
        );

        // An uncounted retry does not change the attempts.
        h.human_post(&room, draft(&["impl"], "three"))
            .await
            .unwrap();
        h.claim(&room, "impl", "i5").await.unwrap();
        h.link.take();
        h.finish(&room, "impl", "i5", retry(false)).await;
        let delivery = &h.deliveries(&room, 3).await["impl"];
        assert_eq!(delivery.state, DeliveryState::Pending);
        assert_eq!(delivery.attempts, 0);
        assert_eq!(h.link.take_wakes(), [impl_id]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn failed_for_keeps_the_earlier_failures_of_the_message() {
        let h = Harness::new().await;
        let room = h.room(&["impl", "reviewer"]).await;
        h.human_post(&room, draft(&["impl", "reviewer"], "one"))
            .await
            .unwrap();
        for name in ["impl", "reviewer"] {
            for n in 0..3 {
                let input = format!("{name}-{n}");
                h.claim(&room, name, &input).await.unwrap();
                h.finish(&room, name, &input, retry(true)).await;
            }
        }
        let last = h
            .sink
            .take()
            .into_iter()
            .filter_map(|event| match event {
                UiEvent::MessageAppended(view) => Some(view),
                _ => None,
            })
            .next_back()
            .unwrap();
        let mut failed: Vec<MemberId> = last.failed_for.clone();
        failed.sort();
        let mut expected = vec![h.id(&room, "impl").await, h.id(&room, "reviewer").await];
        expected.sort();
        assert_eq!(failed, expected);
    }

    /// The stopped turn of a removed member ends with a retry with no
    /// attempt counted, and its delivery fails (`docs/design-m2.md`, section
    /// 5.7). `failedFor` still holds the earlier failures of the message.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn failed_for_of_a_removed_member_keeps_the_earlier_failures() {
        let mut h = Harness::new().await;
        let room = h.room(&["impl", "reviewer"]).await;
        h.human_post(&room, draft(&["impl", "reviewer"], "one"))
            .await
            .unwrap();
        for n in 0..3 {
            let input = format!("impl-{n}");
            h.claim(&room, "impl", &input).await.unwrap();
            h.finish(&room, "impl", &input, retry(true)).await;
        }
        h.claim(&room, "reviewer", "reviewer-0").await.unwrap();
        let reviewer = h.id(&room, "reviewer").await;
        let mut writer = h.stop().await;
        writer.remove_member(&reviewer, 1).await.unwrap();
        h.restart_with(writer);
        h.sink.take();
        h.finish(&room, "reviewer", "reviewer-0", retry(false))
            .await;
        let last = h
            .sink
            .take()
            .into_iter()
            .filter_map(|event| match event {
                UiEvent::MessageAppended(view) => Some(view),
                _ => None,
            })
            .next_back()
            .expect("the failure of the removed member is emitted");
        let mut failed: Vec<MemberId> = last.failed_for.clone();
        failed.sort();
        let mut expected = vec![h.id(&room, "impl").await, reviewer];
        expected.sort();
        assert_eq!(failed, expected);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_claim_of_a_busy_member_takes_only_the_new_deliveries() {
        let h = Harness::new().await;
        let room = h.room(&["impl"]).await;
        h.human_post(&room, draft(&["impl"], "one")).await.unwrap();
        let first = h.claim(&room, "impl", "i1").await.unwrap();
        assert_eq!(
            first.items.iter().map(|item| item.seq).collect::<Vec<_>>(),
            [1]
        );

        h.human_post(&room, draft(&["impl"], "two")).await.unwrap();
        let second = h.claim(&room, "impl", "i2").await.unwrap();
        assert_eq!(
            second.items.iter().map(|item| item.seq).collect::<Vec<_>>(),
            [2]
        );

        let one = &h.deliveries(&room, 1).await["impl"];
        assert_eq!(
            (one.state, one.input_id.clone()),
            (DeliveryState::InTurn, Some(InputId::from("i1")))
        );
        let two = &h.deliveries(&room, 2).await["impl"];
        assert_eq!(
            (two.state, two.input_id.clone()),
            (DeliveryState::InTurn, Some(InputId::from("i2")))
        );
        assert_eq!(h.claim(&room, "impl", "i3").await, None);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn member_changed_carries_the_pending_count() {
        let h = Harness::new().await;
        let room = h.room(&["impl", "reviewer"]).await;

        h.human_post(&room, draft(&["impl", "reviewer"], "one"))
            .await
            .unwrap();
        assert_eq!(
            h.take_member_changes(),
            [("impl".into(), 1), ("reviewer".into(), 1)]
        );
        h.human_post(&room, draft(&["impl"], "two")).await.unwrap();
        assert_eq!(h.take_member_changes(), [("impl".into(), 2)]);

        h.claim(&room, "impl", "i1").await.unwrap();
        assert_eq!(h.take_member_changes(), [("impl".into(), 0)]);
        h.human_post(&room, draft(&["impl"], "three"))
            .await
            .unwrap();
        assert_eq!(h.take_member_changes(), [("impl".into(), 1)]);
        h.finish(&room, "impl", "i1", retry(true)).await;
        assert_eq!(h.take_member_changes(), [("impl".into(), 3)]);

        h.claim(&room, "impl", "i2").await.unwrap();
        assert_eq!(h.take_member_changes(), [("impl".into(), 0)]);
        h.finish(&room, "impl", "i2", InputOutcome::Done).await;
        assert_eq!(h.take_member_changes(), [("impl".into(), 0)]);
        // A finish that changes nothing sends no event.
        h.finish(&room, "impl", "i2", InputOutcome::Done).await;
        assert!(h.take_member_changes().is_empty());
        // The pending count of reviewer did not change.
        assert_eq!(
            h.store.pending_counts(&room.id).await.unwrap(),
            [(h.id(&room, "reviewer").await, 1)]
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn set_member_status_writes_and_emits_the_full_view() {
        let h = Harness::new().await;
        let room = h.room(&["impl"]).await;
        let impl_id = h.id(&room, "impl").await;
        h.human_post(&room, draft(&["impl"], "one")).await.unwrap();
        h.sink.take();

        let status = MemberStatus {
            process_preset: None,
            state: MemberState::Error,
            error: Some(MemberError {
                kind: MemberErrorKind::LoginNeeded,
                message: "log in".into(),
            }),
            route: None,
            hold: None,
            context: None,
            queued: None,
        };
        h.hub
            .set_member_status(impl_id.clone(), status.clone())
            .await
            .unwrap();
        let row = h.store.member(&impl_id).await.unwrap().unwrap();
        assert_eq!(row.status, status);
        assert_eq!(
            h.sink.take(),
            [UiEvent::MemberChanged(MemberView::from_member(&row, 1))]
        );

        let error = h
            .hub
            .set_member_status(MemberId::from("nobody"), status)
            .await
            .unwrap_err();
        assert!(matches!(error, HubError::MemberNotFound(_)), "{error:?}");
        assert!(h.sink.take().is_empty());
    }

    /// `docs/design-m3.md`, section 13.2 (review of PR #289, P2-5): a
    /// change into or out of `needs_approval` also emits the room with its
    /// new count. Another change emits only the member.
    #[tokio::test]
    async fn a_needs_approval_change_emits_the_room_with_its_count() {
        let h = Harness::new().await;
        let room = h.room(&["impl"]).await;
        let impl_id = h.id(&room, "impl").await;
        h.sink.take();
        let room_counts = |events: &[UiEvent]| -> Vec<u32> {
            events
                .iter()
                .filter_map(|event| match event {
                    UiEvent::RoomChanged(summary) => Some(summary.needs_approval),
                    _ => None,
                })
                .collect()
        };

        h.hub
            .set_member_status(
                impl_id.clone(),
                MemberStatus::new(MemberState::NeedsApproval),
            )
            .await
            .unwrap();
        assert_eq!(room_counts(&h.sink.take()), [1]);
        // A second status in `needs_approval` changes no count.
        h.hub
            .set_member_status(
                impl_id.clone(),
                MemberStatus::new(MemberState::NeedsApproval),
            )
            .await
            .unwrap();
        assert_eq!(room_counts(&h.sink.take()), Vec::<u32>::new());
        h.hub
            .set_member_status(impl_id.clone(), MemberStatus::new(MemberState::Running))
            .await
            .unwrap();
        assert_eq!(room_counts(&h.sink.take()), [0]);
    }

    /// Issue #500 (`docs/design-m3.md`, section 19.4; verify round of PR
    /// #516, P2-A): a status that changes only the preset of the process
    /// emits the room, with its new `full_auto_ending`. The room list
    /// follows that payload. A status with the same process preset emits
    /// no room.
    #[tokio::test]
    async fn a_change_of_the_process_preset_alone_emits_the_room() {
        let h = Harness::new().await;
        let room = h.room(&["impl"]).await;
        let impl_id = h.id(&room, "impl").await;
        // The own preset of the agent: Ask (the harness gives Full auto).
        let row = h.store.member(&impl_id).await.unwrap().unwrap();
        let mut settings = row.agent_settings();
        settings.permission_preset = crate::model::PermissionPreset::Ask;
        h.hub
            .edit_member(impl_id.clone(), settings, row.launch_preset())
            .await
            .unwrap();
        let idle_on = |preset| MemberStatus {
            process_preset: Some(preset),
            ..MemberStatus::new(MemberState::Idle)
        };
        h.hub
            .set_member_status(impl_id.clone(), MemberStatus::new(MemberState::Idle))
            .await
            .unwrap();
        h.sink.take();
        let endings = |events: &[UiEvent]| -> Vec<bool> {
            events
                .iter()
                .filter_map(|event| match event {
                    UiEvent::RoomChanged(summary) => Some(summary.full_auto_ending),
                    _ => None,
                })
                .collect()
        };

        // The process still runs on Full auto: the room says so.
        h.hub
            .set_member_status(
                impl_id.clone(),
                idle_on(crate::model::PermissionPreset::FullAuto),
            )
            .await
            .unwrap();
        assert_eq!(endings(&h.sink.take()), [true]);
        // The same status again: no room.
        h.hub
            .set_member_status(
                impl_id.clone(),
                idle_on(crate::model::PermissionPreset::FullAuto),
            )
            .await
            .unwrap();
        assert_eq!(endings(&h.sink.take()), Vec::<bool>::new());
        // The apply: only the process preset changes, and the room ends
        // the badge.
        h.hub
            .set_member_status(
                impl_id.clone(),
                idle_on(crate::model::PermissionPreset::Ask),
            )
            .await
            .unwrap();
        assert_eq!(endings(&h.sink.take()), [false]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn shutdown_handles_the_queue_then_each_call_gives_stopped() {
        let mut h = Harness::new().await;
        let room = h.room(&["impl"]).await;
        let writer = h.stop().await;

        // Two posts, a shutdown and one more post wait in the queue before
        // the hub runs. The hub handles the full queue, also the post after
        // the shutdown.
        let (hub, rx) = HubHandle::channel(HUB_CHANNEL_CAPACITY);
        let queue_post = |n: usize| {
            let (hub, room) = (hub.clone(), room.id.clone());
            tokio::spawn(async move {
                hub.post(
                    PostOrigin::Human { room },
                    draft(&["impl"], &format!("queued {n}")),
                )
                .await
            })
        };
        let mut posts = Vec::new();
        for n in 0..2 {
            posts.push(queue_post(n));
            while rx.len() < n + 1 {
                tokio::task::yield_now().await;
            }
        }
        let stopping = {
            let hub = hub.clone();
            tokio::spawn(async move { hub.shutdown().await })
        };
        while rx.len() < 3 {
            tokio::task::yield_now().await;
        }
        posts.push(queue_post(2));
        while rx.len() < 4 {
            tokio::task::yield_now().await;
        }
        let task = tokio::spawn(
            Hub::new(
                writer,
                h.store.clone(),
                Arc::clone(&h.link) as Arc<dyn SupervisorLink>,
                Arc::clone(&h.events),
                Arc::new(SystemClock),
            )
            .run(rx),
        );
        // The shutdown returns after each post in the queue is handled.
        stopping.await.unwrap();
        let mut seqs = Vec::new();
        for post in posts {
            seqs.push(post.await.unwrap().unwrap().seq);
        }
        assert_eq!(seqs, [1, 2, 3]);
        task.await.unwrap();

        let impl_id = h.id(&room, "impl").await;
        let human = PostOrigin::Human {
            room: room.id.clone(),
        };
        assert!(matches!(
            hub.create_room(h.spec("other", &["impl"])).await,
            Err(HubError::Stopped)
        ));
        assert!(matches!(
            hub.post(human, draft(&["impl"], "late")).await,
            Err(HubError::Stopped)
        ));
        assert!(matches!(
            hub.claim_deliveries(impl_id.clone(), InputId::from("i1"))
                .await,
            Err(HubError::Stopped)
        ));
        assert!(matches!(
            hub.finish_inputs(
                impl_id.clone(),
                vec![InputId::from("i1")],
                None,
                InputOutcome::Done
            )
            .await,
            Err(HubError::Stopped)
        ));
        assert!(matches!(
            hub.set_member_status(impl_id, MemberStatus::new(MemberState::Idle))
                .await,
            Err(HubError::Stopped)
        ));
        // A shutdown of a stopped hub returns at once.
        hub.shutdown().await;
        assert_eq!(h.all_messages(&room).await.len(), 3);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn the_handle_of_spawn_hub_gives_stopped_after_shutdown() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join(DATABASE_FILE)).await.unwrap();
        let writer = store.take_hub_writer().unwrap();
        let link: Arc<dyn SupervisorLink> = Arc::new(RecordingLink::default());
        let events: Arc<dyn EventSink> = Arc::new(RecordingSink::new());
        let (hub, task) = spawn_hub(writer, store, link, events);
        hub.shutdown().await;
        task.await.unwrap();
        let error = hub
            .post(
                PostOrigin::Human {
                    room: RoomId::from("r"),
                },
                draft(&["impl"], "x"),
            )
            .await
            .unwrap_err();
        assert!(matches!(error, HubError::Stopped), "{error:?}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_store_error_answers_store_and_the_hub_stays_alive() {
        let mut h = Harness::new().await;
        let room = h.room(&["impl"]).await;
        h.human_post(&room, draft(&["impl"], "one")).await.unwrap();
        h.sink.take();
        h.link.take();

        // Each call to the store fails from now on.
        h.store.close().await;
        let error = h
            .human_post(&room, draft(&["impl"], "two"))
            .await
            .unwrap_err();
        assert!(matches!(error, HubError::Store(_)), "{error:?}");
        let error = h
            .hub
            .claim_deliveries(MemberId::from("x"), InputId::from("i1"))
            .await
            .unwrap_err();
        assert!(matches!(error, HubError::Store(_)), "{error:?}");
        let error = h
            .hub
            .create_room(h.spec("other", &["impl"]))
            .await
            .unwrap_err();
        assert!(matches!(error, HubError::Store(_)), "{error:?}");
        assert!(h.sink.take().is_empty());
        assert!(h.link.take().is_empty());
        drop(h.stop().await);

        // The failed post did not move `seq`: a new store continues at 2.
        let store = Store::open(&h.dir.path().join(DATABASE_FILE))
            .await
            .unwrap();
        h.store = store;
        let writer = h.store.take_hub_writer().unwrap();
        h.restart_with(writer);
        assert_eq!(
            h.human_post(&room, draft(&["impl"], "two"))
                .await
                .unwrap()
                .seq,
            2
        );
    }

    /// A hub with no task, for the tests that call `handle` with a reply
    /// whose receiver is dropped.
    async fn manual_hub(h: &mut Harness) -> Hub {
        let writer = h.stop().await;
        Hub::new(
            writer,
            h.store.clone(),
            Arc::clone(&h.link) as Arc<dyn SupervisorLink>,
            Arc::clone(&h.events),
            Arc::new(SystemClock),
        )
    }

    /// A wall clock at a fixed time. It counts each wait for a time that is
    /// due, which returns at once.
    struct FixedClock {
        due_waits: std::sync::atomic::AtomicU32,
    }

    impl crate::clock::WallClock for FixedClock {
        fn now(&self) -> UnixMillis {
            1_000
        }

        fn sleep_until(
            &self,
            at: UnixMillis,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
            if at <= self.now() {
                self.due_waits
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Box::pin(std::future::ready(()))
            } else {
                Box::pin(std::future::pending())
            }
        }
    }

    /// The stub rule of wave 0 (#213): `on_deadline` removes each due
    /// deadline, so the loop waits for it one time and does not spin. The
    /// next command still gets its answer.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_due_deadline_fires_once_and_the_loop_still_answers() {
        let mut h = Harness::new().await;
        let room = h.room(&["impl"]).await;
        let writer = h.stop().await;
        let clock = Arc::new(FixedClock {
            due_waits: std::sync::atomic::AtomicU32::new(0),
        });
        let mut hub = Hub::new(
            writer,
            h.store.clone(),
            Arc::clone(&h.link) as Arc<dyn SupervisorLink>,
            Arc::clone(&h.events),
            Arc::clone(&clock) as Arc<dyn crate::clock::WallClock>,
        );
        hub.deadlines.insert((500, room.id.clone(), 1));
        let (handle, rx) = HubHandle::channel(8);
        let task = tokio::spawn(hub.run(rx));
        // The hub reads the database before its loop. On a slow system that
        // takes more than 100 ms, so wait for the first wait of the loop,
        // and then give the loop the time to spin.
        let started = std::time::Instant::now();
        while clock.due_waits.load(std::sync::atomic::Ordering::SeqCst) == 0 {
            assert!(
                started.elapsed() < std::time::Duration::from_secs(5),
                "the loop did not wait for the due deadline"
            );
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert_eq!(
            clock.due_waits.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "the loop waited again for a deadline that fired"
        );
        tokio::time::timeout(std::time::Duration::from_secs(5), handle.shutdown())
            .await
            .expect("the hub answers after its deadline");
        task.await.unwrap();
    }

    /// M4 (`docs/design-m4.md`, section 7.4): `urgent` comes after the
    /// wakes, for each agent in `After.urgents`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn apply_sends_urgent_after_the_wakes() {
        let mut h = Harness::new().await;
        let hub = manual_hub(&mut h).await;
        let (a, b) = (MemberId::from("a"), MemberId::from("b"));
        hub.apply(After {
            urgents: vec![a.clone()],
            wakes: vec![a.clone(), b.clone()],
            added: vec![b.clone()],
            ..After::default()
        });
        assert_eq!(
            h.link.take(),
            [
                Signal::Added(b.clone()),
                Signal::Wake(a.clone()),
                Signal::Wake(b),
                Signal::Urgent(a)
            ]
        );
    }

    /// M4 (section 7.4), P2-4 of the review of PR #338: the fill of
    /// `After.urgents` in the real `post`. Each agent recipient of a stored
    /// urgent message gets `wake`, then `urgent`; the human gets neither.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn post_of_an_urgent_message_gives_urgent_after_the_wakes() {
        let mut h = Harness::new().await;
        let room = h.room(&["impl", "review"]).await;
        let impl_id = h.id(&room, "impl").await;
        let review_id = h.id(&room, "review").await;
        let mut hub = manual_hub(&mut h).await;
        h.link.take();
        let (reply, answer) = oneshot::channel();
        let command = HubCommand::Post {
            origin: PostOrigin::Human {
                room: room.id.clone(),
            },
            draft: MessageDraft {
                urgent: true,
                ..draft(&["impl", "review"], "now")
            },
            reply,
        };
        assert!(hub.handle(command).await.is_none());
        answer.await.unwrap().unwrap();
        assert!(h.all_messages(&room).await.remove(0).urgent);
        let signals = h.link.take();
        let wakes: Vec<usize> = signals
            .iter()
            .enumerate()
            .filter(|(_, signal)| matches!(signal, Signal::Wake(_)))
            .map(|(index, _)| index)
            .collect();
        let urgents: Vec<&Signal> = signals
            .iter()
            .filter(|signal| matches!(signal, Signal::Urgent(_)))
            .collect();
        assert_eq!(
            urgents,
            [&Signal::Urgent(impl_id), &Signal::Urgent(review_id)],
            "{signals:?}"
        );
        let first_urgent = signals
            .iter()
            .position(|signal| matches!(signal, Signal::Urgent(_)))
            .unwrap();
        assert!(wakes.iter().all(|&wake| wake < first_urgent), "{signals:?}");
    }

    /// M4 (section 7.4): only an urgent stored message gives `urgent`, and
    /// only for its agent recipients, after their wakes. A post of a normal
    /// message gives no `urgent`. Until issue 2.1 the hub stores no urgent
    /// message, so the test stores one with the writer of the store.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn an_urgent_stored_message_reaches_urgent_after_its_wake() {
        let mut h = Harness::new().await;
        let room = h.room(&["impl", "review"]).await;
        h.link.take();
        h.human_post(&room, draft(&["impl"], "one")).await.unwrap();
        assert!(
            !h.link
                .take()
                .iter()
                .any(|signal| matches!(signal, Signal::Urgent(_))),
            "a normal message gives no urgent"
        );
        let normal = h.all_messages(&room).await.remove(0);
        let members = h.store.members(&room.id).await.unwrap();
        let human = members
            .iter()
            .find(|member| member.kind == MemberKind::Human)
            .unwrap();
        let agents: Vec<&Member> = members
            .iter()
            .filter(|member| member.kind == MemberKind::Agent)
            .collect();
        // The two agents and the moderator (M5).
        assert_eq!(agents.len(), 3);
        assert!(urgent_recipients(&normal, &agents).is_empty());

        // The test helper: an urgent row to both agents and the human.
        let mut hub = manual_hub(&mut h).await;
        let to: Vec<MemberId> = members.iter().map(|member| member.id.clone()).collect();
        let stored = hub
            .writer
            .append_message(
                &crate::store::NewMessage {
                    room_id: room.id.clone(),
                    from: human.id.clone(),
                    to: to.clone(),
                    kind: MessageKind::Message,
                    body: "now".to_owned(),
                    reply_to: None,
                    depth: 0,
                    urgent: true,
                    routing_state: RoutingState::Addressed,
                    sent_in_turn: None,
                },
                &to,
            )
            .await
            .unwrap();
        let message = h.all_messages(&room).await.pop().unwrap();
        assert_eq!(message, stored);
        assert!(message.urgent);

        let recipients: Vec<&Member> = members.iter().collect();
        let after = After {
            wakes: agents.iter().map(|agent| agent.id.clone()).collect(),
            urgents: urgent_recipients(&message, &recipients),
            ..After::default()
        };
        hub.apply(after);
        let signals = h.link.take();
        let ids: Vec<MemberId> = agents.iter().map(|agent| agent.id.clone()).collect();
        let mut expected: Vec<Signal> = ids.iter().cloned().map(Signal::Wake).collect();
        expected.extend(ids.into_iter().map(Signal::Urgent));
        assert_eq!(signals, expected, "no urgent for the human");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_post_whose_caller_is_gone_stays_committed_and_wakes() {
        let mut h = Harness::new().await;
        let room = h.room(&["impl"]).await;
        let mut hub = manual_hub(&mut h).await;
        let (reply, answer) = oneshot::channel();
        drop(answer);
        let command = HubCommand::Post {
            origin: PostOrigin::Human {
                room: room.id.clone(),
            },
            draft: draft(&["impl"], "one"),
            reply,
        };
        assert!(hub.handle(command).await.is_none());
        assert_eq!(h.all_messages(&room).await.len(), 1);
        assert_eq!(h.link.take_wakes(), [h.id(&room, "impl").await]);
        assert!(
            h.sink
                .take()
                .iter()
                .any(|event| matches!(event, UiEvent::MessageAppended(view) if view.seq == 1))
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_claim_whose_caller_is_gone_returns_its_deliveries_to_pending() {
        let mut h = Harness::new().await;
        let room = h.room(&["impl"]).await;
        h.human_post(&room, draft(&["impl"], "one")).await.unwrap();
        h.sink.take();
        h.link.take();
        let impl_id = h.id(&room, "impl").await;
        let mut hub = manual_hub(&mut h).await;

        let (reply, answer) = oneshot::channel();
        drop(answer);
        let command = HubCommand::ClaimDeliveries {
            member: impl_id.clone(),
            input: InputId::from("i1"),
            reply,
        };
        assert!(hub.handle(command).await.is_none());
        let delivery = &h.deliveries(&room, 1).await["impl"];
        assert_eq!(delivery.state, DeliveryState::Pending);
        assert_eq!(delivery.attempts, 0);
        assert_eq!(delivery.input_id, None);
        // The claim showed 0 pending, the return shows 1 again, and the
        // member gets a wake to claim them again.
        assert_eq!(
            h.take_member_changes(),
            [("impl".into(), 0), ("impl".into(), 1)]
        );
        assert_eq!(h.link.take_wakes(), std::slice::from_ref(&impl_id));

        // The next claim gets the message.
        let (reply, answer) = oneshot::channel();
        let command = HubCommand::ClaimDeliveries {
            member: impl_id,
            input: InputId::from("i2"),
            reply,
        };
        assert!(hub.handle(command).await.is_none());
        let Claim::Batch(batch) = answer.await.unwrap().unwrap() else {
            panic!("the claim gives a batch");
        };
        assert_eq!(batch.items.len(), 1);
    }

    /// Issue #220 (review of PR #232): the turn budget counts a turn only
    /// when it started. A dropped claim and a batch that returns with no
    /// turn ID count nothing. The finish of a turn counts one.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn only_a_turn_that_started_adds_1_to_turns_used() {
        let mut h = Harness::new().await;
        let room = h.room(&["impl"]).await;
        h.human_post(&room, draft(&["impl"], "one")).await.unwrap();
        let impl_id = h.id(&room, "impl").await;
        let mut hub = manual_hub(&mut h).await;
        let turns_used = |h: &Harness| {
            let store = h.store.clone();
            let id = room.id.clone();
            read_now(async move { store.room(&id).await.unwrap().unwrap().turns_used })
        };

        // A dropped claim.
        let (reply, answer) = oneshot::channel();
        drop(answer);
        let command = HubCommand::ClaimDeliveries {
            member: impl_id.clone(),
            input: InputId::from("i1"),
            reply,
        };
        assert!(hub.handle(command).await.is_none());
        assert_eq!(turns_used(&h), 0);
        h.restart_with(hub.writer);

        // A batch that the supervisor returns with no turn.
        assert!(h.claim(&room, "impl", "i2").await.is_some());
        h.hub
            .finish_inputs(
                impl_id.clone(),
                vec![InputId::from("i2")],
                None,
                retry(false),
            )
            .await
            .unwrap();
        assert_eq!(turns_used(&h), 0);

        // A turn that started and failed counts, as a turn that ends.
        assert!(h.claim(&room, "impl", "i3").await.is_some());
        h.hub
            .finish_inputs(
                impl_id.clone(),
                vec![InputId::from("i3")],
                Some(TurnId::from("t3")),
                retry(true),
            )
            .await
            .unwrap();
        assert_eq!(turns_used(&h), 1);
        assert!(h.claim(&room, "impl", "i4").await.is_some());
        for _ in 0..2 {
            h.hub
                .finish_inputs(
                    impl_id.clone(),
                    vec![InputId::from("i4")],
                    Some(TurnId::from("t4")),
                    InputOutcome::Done,
                )
                .await
                .unwrap();
        }
        // The second finish of the same input changes nothing, so it does
        // not count the turn again.
        assert_eq!(turns_used(&h), 2);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_claim_lost_after_the_answer_is_returned_by_the_finish_of_its_owner() {
        let mut h = Harness::new().await;
        let room = h.room(&["impl"]).await;
        h.human_post(&room, draft(&["impl"], "one")).await.unwrap();
        let impl_id = h.id(&room, "impl").await;
        let mut hub = manual_hub(&mut h).await;

        // The hub answers, and the caller drops the answer unread. The hub
        // cannot see it: the delivery stays `in_turn` with the input.
        let (reply, answer) = oneshot::channel();
        let command = HubCommand::ClaimDeliveries {
            member: impl_id.clone(),
            input: InputId::from("i1"),
            reply,
        };
        assert!(hub.handle(command).await.is_none());
        drop(answer);
        let delivery = &h.deliveries(&room, 1).await["impl"];
        assert_eq!(delivery.state, DeliveryState::InTurn);
        h.sink.take();
        h.link.take();

        // The owner of the input finishes it with no attempt counted.
        let (reply, answer) = oneshot::channel();
        let command = HubCommand::FinishInputs {
            member: impl_id.clone(),
            inputs: vec![InputId::from("i1")],
            turn: None,
            outcome: retry(false),
            reply,
        };
        assert!(hub.handle(command).await.is_none());
        answer.await.unwrap().unwrap();
        let delivery = &h.deliveries(&room, 1).await["impl"];
        assert_eq!(delivery.state, DeliveryState::Pending);
        assert_eq!(delivery.attempts, 0);
        assert_eq!(h.take_member_changes(), [("impl".into(), 1)]);
        assert_eq!(h.link.take_wakes(), std::slice::from_ref(&impl_id));

        // A second finish of the same input changes nothing, so an owner
        // that is not sure can always send it.
        let (reply, answer) = oneshot::channel();
        let command = HubCommand::FinishInputs {
            member: impl_id.clone(),
            inputs: vec![InputId::from("i1")],
            turn: None,
            outcome: retry(false),
            reply,
        };
        assert!(hub.handle(command).await.is_none());
        answer.await.unwrap().unwrap();
        assert_eq!(h.deliveries(&room, 1).await["impl"].attempts, 0);
        assert!(h.take_member_changes().is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_failed_retry_still_wakes_for_a_delivery_that_came_during_the_turn() {
        let h = Harness::new().await;
        let room = h.room(&["impl"]).await;
        let impl_id = h.id(&room, "impl").await;
        h.human_post(&room, draft(&["impl"], "one")).await.unwrap();
        for input in ["i1", "i2"] {
            h.claim(&room, "impl", input).await.unwrap();
            h.finish(&room, "impl", input, retry(true)).await;
        }
        h.claim(&room, "impl", "i3").await.unwrap();
        // Message 2 comes while the turn runs.
        h.human_post(&room, draft(&["impl"], "two")).await.unwrap();
        h.link.take();

        // The third counted retry sets message 1 to `failed` and returns
        // nothing to `pending`. Message 2 waits, so the member gets a wake.
        h.finish(&room, "impl", "i3", retry(true)).await;
        assert_eq!(
            h.deliveries(&room, 1).await["impl"].state,
            DeliveryState::Failed
        );
        assert_eq!(
            h.deliveries(&room, 2).await["impl"].state,
            DeliveryState::Pending
        );
        assert_eq!(h.link.take_wakes(), [impl_id]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn no_wake_after_done_also_with_a_pending_delivery() {
        let h = Harness::new().await;
        let room = h.room(&["impl"]).await;
        h.human_post(&room, draft(&["impl"], "one")).await.unwrap();
        h.claim(&room, "impl", "i1").await.unwrap();
        h.human_post(&room, draft(&["impl"], "two")).await.unwrap();
        h.link.take();
        // After `Done` the supervisor claims again itself.
        h.finish(&room, "impl", "i1", InputOutcome::Done).await;
        assert_eq!(
            h.deliveries(&room, 2).await["impl"].state,
            DeliveryState::Pending
        );
        assert!(h.link.take().is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn deliveries_that_fail_together_emit_each_message_then_the_member() {
        let h = Harness::new().await;
        let room = h.room(&["impl", "reviewer"]).await;
        let (impl_id, reviewer) = (h.id(&room, "impl").await, h.id(&room, "reviewer").await);
        // Message 1 also goes to reviewer, whose delivery failed before.
        h.human_post(&room, draft(&["impl", "reviewer"], "one"))
            .await
            .unwrap();
        for input in ["r1", "r2", "r3"] {
            h.claim(&room, "reviewer", input).await.unwrap();
            h.finish(&room, "reviewer", input, retry(true)).await;
        }
        h.human_post(&room, draft(&["impl"], "two")).await.unwrap();
        for input in ["i1", "i2"] {
            assert_eq!(h.claim(&room, "impl", input).await.unwrap().items.len(), 2);
            h.finish(&room, "impl", input, retry(true)).await;
        }
        h.claim(&room, "impl", "i3").await.unwrap();
        h.human_post(&room, draft(&["impl"], "three"))
            .await
            .unwrap();
        h.sink.take();

        h.finish(&room, "impl", "i3", retry(true)).await;
        let one = h.message(&room, 1).await;
        let two = h.message(&room, 2).await;
        let impl_row = h.store.member(&impl_id).await.unwrap().unwrap();
        let events = h.sink.take();
        assert_eq!(
            events[..3],
            [
                UiEvent::MessageAppended(MessageView::from_message(
                    &one,
                    vec![reviewer, impl_id.clone()]
                )),
                UiEvent::MessageAppended(MessageView::from_message(&two, vec![impl_id])),
                // Message 3 is still pending.
                UiEvent::MemberChanged(MemberView::from_member(&impl_row, 1)),
            ]
        );
        // M5 (`docs/design-m5.md`, section 9.3): a counted turn changes the
        // counts of the room, and `RoomChanged` comes last.
        assert!(
            matches!(&events[3..], [UiEvent::RoomChanged(summary)] if summary.turns_used == 6),
            "{events:?}"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn create_room_refuses_the_name_of_a_closed_room() {
        let mut h = Harness::new().await;
        let room = h.room(&["impl"]).await;
        let mut writer = h.stop().await;
        writer
            .set_room_state(&room.id, RoomState::Closed, None)
            .await
            .unwrap();
        h.restart_with(writer);
        let error = h
            .hub
            .create_room(h.spec("Billing", &["impl"]))
            .await
            .unwrap_err();
        assert!(matches!(error, HubError::InvalidRoom(_)), "{error:?}");
        assert_eq!(h.store.rooms().await.unwrap().len(), 1);
    }

    /// A second connection to the database of the hub, for the tests that
    /// make a write of the hub fail.
    async fn second_connection(h: &Harness) -> sqlx::SqliteConnection {
        use sqlx::ConnectOptions;
        sqlx::sqlite::SqliteConnectOptions::new()
            .filename(h.dir.path().join(DATABASE_FILE))
            .connect()
            .await
            .unwrap()
    }

    /// Makes each write of the hub to `table` fail inside its transaction,
    /// after the reads of the command. `None` removes the fault.
    async fn fault(conn: &mut sqlx::SqliteConnection, table: Option<&str>) {
        let sql = match table {
            Some("messages") => {
                "CREATE TRIGGER test_fault BEFORE INSERT ON messages \
                                 BEGIN SELECT RAISE(ABORT, 'test fault'); END"
            }
            Some(_) => {
                "CREATE TRIGGER test_fault BEFORE UPDATE ON deliveries \
                        BEGIN SELECT RAISE(ABORT, 'test fault'); END"
            }
            None => "DROP TRIGGER test_fault",
        };
        sqlx::query(sql).execute(conn).await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_store_error_in_the_write_changes_nothing_and_sends_nothing() {
        let h = Harness::new().await;
        let room = h.room(&["impl"]).await;
        h.human_post(&room, draft(&["impl"], "one")).await.unwrap();
        h.sink.take();
        h.link.take();
        let mut conn = second_connection(&h).await;

        // The insert of the message fails after `next_seq` moved in the same
        // transaction.
        fault(&mut conn, Some("messages")).await;
        let error = h
            .human_post(&room, draft(&["impl"], "two"))
            .await
            .unwrap_err();
        assert!(matches!(error, HubError::Store(_)), "{error:?}");
        fault(&mut conn, None).await;
        // The claim fails in its update.
        fault(&mut conn, Some("deliveries")).await;
        let error = h
            .hub
            .claim_deliveries(h.id(&room, "impl").await, InputId::from("i1"))
            .await
            .unwrap_err();
        assert!(matches!(error, HubError::Store(_)), "{error:?}");
        fault(&mut conn, None).await;
        assert!(h.sink.take().is_empty());
        assert!(h.link.take().is_empty());
        assert_eq!(
            h.deliveries(&room, 1).await["impl"].state,
            DeliveryState::Pending
        );

        // No gap in `seq`, and the counts are correct.
        assert_eq!(
            h.human_post(&room, draft(&["impl"], "two"))
                .await
                .unwrap()
                .seq,
            2
        );
        assert_eq!(h.take_member_changes(), [("impl".into(), 2)]);
        let batch = h.claim(&room, "impl", "i2").await.unwrap();
        assert_eq!(
            batch.items.iter().map(|item| item.seq).collect::<Vec<_>>(),
            [1, 2]
        );

        // The finish fails in its update: the deliveries stay `in_turn`.
        fault(&mut conn, Some("deliveries")).await;
        h.sink.take();
        h.link.take();
        let error = h
            .hub
            .finish_inputs(
                h.id(&room, "impl").await,
                vec![InputId::from("i2")],
                None,
                retry(true),
            )
            .await
            .unwrap_err();
        assert!(matches!(error, HubError::Store(_)), "{error:?}");
        fault(&mut conn, None).await;
        assert!(h.sink.take().is_empty());
        assert!(h.link.take().is_empty());
        let one = &h.deliveries(&room, 1).await["impl"];
        assert_eq!((one.state, one.attempts), (DeliveryState::InTurn, 0));
        h.finish(&room, "impl", "i2", retry(true)).await;
        let one = &h.deliveries(&room, 1).await["impl"];
        assert_eq!((one.state, one.attempts), (DeliveryState::Pending, 1));
    }

    // ---- M5 (`docs/design-m5.md`): the contracts of issue 0.1b ----

    /// A room whose moderator has the first name of `agents`.
    async fn moderated_room(h: &Harness, agents: &[&str]) -> Room {
        let mut spec = h.spec("billing", &agents[1..]);
        spec.moderator = Some(test_moderator(agents[0]));
        let snapshot = h.hub.create_room(spec).await.unwrap();
        h.sink.take();
        h.link.take();
        h.store.room(&snapshot.room.id).await.unwrap().unwrap()
    }

    /// Section 16, "Room turn budget": a counted turn of the moderator adds
    /// 1 to `turns_used` and to `moderator_turns`; a turn of another agent
    /// only to `turns_used`. A `RoomSummary` has the counts.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_turn_of_the_moderator_counts_in_the_budget() {
        let h = Harness::new().await;
        let room = moderated_room(&h, &["lead", "dev"]).await;
        h.human_post(&room, draft(&["lead", "dev"], "a task"))
            .await
            .unwrap();
        h.claim(&room, "lead", "l1").await.unwrap();
        h.finish(&room, "lead", "l1", InputOutcome::Done).await;
        let row = h.store.room(&room.id).await.unwrap().unwrap();
        assert_eq!((row.turns_used, row.moderator_turns), (1, 1));

        h.claim(&room, "dev", "d1").await.unwrap();
        h.finish(&room, "dev", "d1", InputOutcome::Done).await;
        let row = h.store.room(&room.id).await.unwrap().unwrap();
        assert_eq!((row.turns_used, row.moderator_turns), (2, 1));

        let summary = h
            .hub
            .set_room_state(room.id.clone(), crate::model::RoomAction::Pause)
            .await
            .unwrap();
        assert_eq!((summary.turns_used, summary.moderator_turns), (2, 1));
    }

    /// Sections 6.3 and 9.3: `RoomSummary.waiting` is the count of messages
    /// in `needs_routing`: a message of rule 6.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn the_room_summary_counts_the_messages_that_wait() {
        let h = Harness::new().await;
        let room = moderated_room(&h, &["lead", "dev"]).await;
        let first = h
            .hub
            .set_room_state(room.id.clone(), crate::model::RoomAction::Pause)
            .await
            .unwrap();
        assert_eq!(first.waiting, 0);
        h.hub
            .set_room_state(room.id.clone(), crate::model::RoomAction::Resume)
            .await
            .unwrap();
        // Rule 6: an empty `to` of an agent waits at the gate.
        h.agent_post(&room, "dev", draft(&[], "who reviews this?"))
            .await
            .unwrap();
        let summary = h
            .hub
            .set_room_state(room.id.clone(), crate::model::RoomAction::Pause)
            .await
            .unwrap();
        assert_eq!(summary.waiting, 1);
    }

    /// Section 13.2: a create with `moderator` writes the moderator row: no
    /// `cwd`, no worktree, the preset Ask, the role `moderator`, and `seen`
    /// and `roster_at` as each agent. The supervisor gets it. A spec with no
    /// moderator makes no room (section 13.1).
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_create_with_a_moderator_writes_the_moderator_row() {
        let h = Harness::new().await;
        let mut spec = h.spec("billing", &["dev"]);
        spec.moderator = Some(NewModerator {
            name: "moderator".to_owned(),
            settings: crate::model::ModeratorSettings {
                about: String::new(),
                provider: ProviderId::from("test-provider"),
                model: Some("a-model".to_owned()),
                effort: Some(Effort::Low),
                prompt: "the prompt of the moderator".to_owned(),
                context_policy: None,
                compact_threshold: None,
            },
        });
        let snapshot = h.hub.create_room(spec).await.unwrap();
        let members = h.store.members(&snapshot.room.id).await.unwrap();
        let names: Vec<&str> = members.iter().map(|row| row.name.as_str()).collect();
        assert_eq!(names, ["dev", "moderator", HUMAN_MEMBER_NAME]);
        let dev = &members[0];
        let moderator = &members[1];
        assert!(moderator.is_moderator);
        assert_eq!(moderator.kind, MemberKind::Agent);
        assert_eq!(moderator.role, MODERATOR_ROLE);
        assert_eq!(moderator.permission_preset, Some(PermissionPreset::Ask));
        assert_eq!(moderator.cwd, None);
        assert_eq!(moderator.worktree_path, None);
        assert_eq!(moderator.branch, None);
        assert_eq!(moderator.provider, Some(ProviderId::from("test-provider")));
        assert_eq!(moderator.model.as_deref(), Some("a-model"));
        assert_eq!(moderator.prompt, "the prompt of the moderator");
        assert_eq!(moderator.context_policy, ContextPolicy::default_for(true));
        assert_eq!(moderator.replace_count, 0);
        assert_eq!(moderator.seen, dev.seen);
        assert_eq!(moderator.roster_at, dev.roster_at);
        assert!(h.link.take().contains(&Signal::Added(moderator.id.clone())));

        // No moderator: no room.
        let mut plain = h.spec("plain", &["dev"]);
        plain.moderator = None;
        assert!(matches!(
            h.hub.create_room(plain).await,
            Err(HubError::ModeratorRequired)
        ));
    }
}
