//! The moderator flow (PRD 7.3; `docs/design-m2.md`, sections 5.3, 5.4 and
//! 5.8): route, dismiss, the reply decision, their checks, the re-flag, the
//! escalation timer, the close proposal and Continue.
//!
//! Each method is a hook of `actor.rs` or `lifecycle.rs`
//! (`docs/design-m2.md`, section 5.2). The rules of `actor.rs` apply: each
//! command reads the rows that it needs before its write, and after its last
//! commit it does no step that can fail. A room event or a timer step after
//! the commit is logged when it fails.
//!
//! The routing states:
//!
//! - Rule 4 gives `needs_routing` and a deadline in `deadlines`. At the
//!   deadline, a message that is still `needs_routing` goes to `needs_human`
//!   ([`Hub::on_deadline`]).
//! - A route, a dismiss or a reply decides the message: the first decision
//!   wins, and the store keeps one decision row for each message.
//! - A room with no active moderator escalates its undecided messages at
//!   once: at the remove of the moderator, at a reopen and at startup.
//!
//! Notes and reasons are text of the user or of an agent: they are not
//! logged.

use std::collections::HashMap;

use super::actor::{After, Hub};
use super::routing::{moderator_of, route, route_again};
use super::validate::validate_draft;
use super::{HubError, PostOrigin, Reply};
use crate::events::UiEvent;
use crate::model::{
    ALL_MEMBERS, DecisionAction, DecisionDraft, Delivery, DeliveryState, HUMAN_MEMBER_NAME,
    InputId, MAX_NOTE_CHARS, Member, MemberId, MemberKind, MemberView, Message, MessageDraft,
    MessageKind, MessageView, PostReceipt, Room, RoomAction, RoomEvent, RoomEventKind, RoomId,
    RoomState, RoomSummary, RoutingDecision, RoutingState, Seq, UnixMillis,
};
use crate::store::{InputOutcome, StoreError};

/// The wait before the timer tries an escalation again after a store
/// error, in milliseconds.
const ESCALATION_RETRY_MILLIS: UnixMillis = 30_000;

/// The page size of the read of the room events for the deadlines.
const ROOM_EVENT_PAGE: u32 = 500;

/// The longest member name that an error text repeats, in characters.
const MAX_ECHOED_NAME_CHARS: usize = 48;

/// The result of a close proposal that passed its checks.
enum Proposal {
    /// The message and the open proposal are committed.
    Open(PostReceipt, After),
    /// Only the message is committed: the write of the proposal failed.
    MessageOnly(After, StoreError),
}

/// A message that a reply of the moderator or the human decides
/// (`docs/design-m2.md`, section 5.3, "The reply decision").
pub(super) struct ReplyTarget {
    /// The undecided message, as it was before the reply.
    pub(super) message: Message,
    /// Its recipients whose delivery failed, for `failedFor`.
    pub(super) failed_for: Vec<MemberId>,
}

impl Hub {
    /// `Decide`: a route or a dismiss of a message in `needs_routing` or
    /// `needs_human`, from the moderator or the human. The first decision
    /// wins.
    ///
    /// The checks, in this order: the caller is an active member of the
    /// room; the room is not closed; the caller is the moderator or the
    /// human (`NotModerator`); the message is in the room (`UnknownSeq`); it
    /// has no decision (`AlreadyDecided`) and is undecided (`NotUndecided`);
    /// the note or the reason follows the body rule and has at most
    /// [`MAX_NOTE_CHARS`] characters; for a route, each name is an active
    /// member or `all`, and at least one member remains without the sender
    /// of the message and the caller (`NoRouteTarget`).
    pub(super) async fn decide(
        &mut self,
        origin: PostOrigin,
        room: &RoomId,
        seq: Seq,
        decision: DecisionDraft,
    ) -> Result<(PostReceipt, After), HubError> {
        let room = self.room_row(room).await?;
        let roster = self.store.members(&room.id).await?;
        let caller = decider(&origin, &room, &roster)?;
        if room.state == RoomState::Closed {
            return Err(HubError::InvalidRoomState { state: room.state });
        }
        if caller.kind != MemberKind::Human && !caller.is_moderator {
            return Err(HubError::NotModerator);
        }
        let message = self.message_row(&room.id, seq).await?;
        self.check_undecided(&message, &roster).await?;
        let failed_before = self.failed_for(&room.id, seq).await?;
        let needs_human = self.store.needs_human_count(&room.id).await?;
        let now = self.clock.now();

        // M5, issue 0.1a (`docs/design-m5.md`, section 9.5, switch off): the
        // draft `Redirect` runs the M2 route with the reason as the note, and
        // `Refuse` the M2 dismiss. `Allow` waits for issue 2.1.
        let (decision, recipients, new_state, to_human) = match decision {
            DecisionDraft::Allow => return Err(HubError::NotImplemented("allow")),
            DecisionDraft::Redirect { to, reason: note } => {
                let note = match note {
                    Some(note) => check_note(&note, &room, caller, &roster)?,
                    None => None,
                };
                let targets = route_targets(&to, &roster, &message.from, &caller.id)?;
                let recipients: Vec<&Member> = targets
                    .iter()
                    .copied()
                    .filter(|member| member.kind != MemberKind::Human)
                    .collect();
                let to_human = targets.len() > recipients.len();
                let decision = RoutingDecision {
                    room_id: room.id.clone(),
                    seq,
                    decided_by: caller.id.clone(),
                    action: DecisionAction::Route,
                    to: targets.iter().map(|member| member.id.clone()).collect(),
                    note,
                    decided_at: now,
                    notice_seq: None,
                };
                (decision, recipients, RoutingState::Routed, to_human)
            }
            DecisionDraft::Refuse { reason } => {
                let reason = reason.unwrap_or_default();
                let reason = check_note(&reason, &room, caller, &roster)?.ok_or_else(|| {
                    HubError::InvalidArguments(
                        "the reason is empty; say why the message needs no routing".into(),
                    )
                })?;
                let decision = RoutingDecision {
                    room_id: room.id.clone(),
                    seq,
                    decided_by: caller.id.clone(),
                    action: DecisionAction::Dismiss,
                    to: Vec::new(),
                    note: Some(reason),
                    decided_at: now,
                    notice_seq: None,
                };
                (decision, Vec::new(), RoutingState::Dismissed, false)
            }
        };
        // A recipient with a delivery of the message (the moderator) gets
        // that row back as the routed delivery: its pending count grows only
        // when the row was not `pending` (`docs/design-m2.md`, section 5.4).
        let (before, mut pending) = if recipients.is_empty() {
            (Vec::new(), HashMap::new())
        } else {
            (
                self.store.deliveries(&room.id, seq).await?,
                self.pending_counts(&room.id).await?,
            )
        };
        let recipient_ids: Vec<MemberId> =
            recipients.iter().map(|member| member.id.clone()).collect();

        let decided = self
            .writer
            .decide(&decision, &recipient_ids, new_state)
            .await?;
        tracing::debug!(
            room = %room.id,
            seq,
            by = %caller.id,
            action = %decision.action,
            deliveries = recipient_ids.len(),
            "the hub decided a message"
        );

        // After the commit.
        self.forget_deadline(&room.id, seq);
        let failed_for = failed_before
            .into_iter()
            .filter(|member| !recipient_ids.contains(member))
            .collect();
        let mut after = After::default();
        after.events.push(UiEvent::MessageAppended(
            MessageView::from_message(&decided, failed_for).with_decision(Some(&decision)),
        ));
        for recipient in &recipients {
            // A re-flagged row is not in the pending count; the routed row
            // is (`reflagged = 0`).
            let had_pending = before.iter().any(|delivery| {
                delivery.recipient == recipient.id
                    && delivery.state == DeliveryState::Pending
                    && !delivery.reflagged
            });
            let count = pending.entry(recipient.id.clone()).or_default();
            if !had_pending {
                *count = count.saturating_add(1);
            }
            after
                .events
                .push(UiEvent::MemberChanged(MemberView::from_member(
                    recipient, *count,
                )));
            after.wakes.push(recipient.id.clone());
        }
        if message.routing_state == RoutingState::NeedsHuman {
            after.events.push(UiEvent::RoomChanged(
                self.summary(&room, &roster, needs_human.saturating_sub(1))
                    .await,
            ));
        }
        // A decided message needs no `needs_routing` row of the moderator.
        self.close_decided_rows(&roster, &mut after).await;
        // A route to the moderator turns its `in_turn` row into a `pending`
        // row: that can free its turn slot (`docs/design-m2.md`, section 5.5).
        if before
            .iter()
            .any(|delivery| delivery.state == DeliveryState::InTurn)
        {
            self.wake_slot_waiters(&room.id, &mut after);
        }
        self.refresh_quiet(&room.id, &mut after).await;
        let receipt = PostReceipt {
            seq,
            delivered_to: recipients
                .iter()
                .map(|member| member.name.clone())
                .collect(),
            to_human,
            notice_seq: None,
            waiting: None,
        };
        Ok((receipt, after))
    }

    /// The reply decision of a post (`docs/design-m2.md`, section 5.3): a
    /// `send` with `reply_to` = an undecided message, from the human or the
    /// active moderator, decides that message. `None` for each other post.
    /// The post commits the decision with its message (`append_reply`).
    pub(super) async fn reply_target(
        &self,
        sender: &Member,
        moderator: Option<&MemberId>,
        reply_to: Option<Seq>,
    ) -> Result<Option<ReplyTarget>, HubError> {
        let Some(seq) = reply_to else {
            return Ok(None);
        };
        let decides = sender.kind == MemberKind::Human || moderator == Some(&sender.id);
        if !decides {
            return Ok(None);
        }
        let message = self.message_row(&sender.room_id, seq).await?;
        if !is_undecided(message.routing_state)
            || !self
                .store
                .decisions(&sender.room_id, seq, seq)
                .await?
                .is_empty()
        {
            return Ok(None);
        }
        let failed_for = self.failed_for(&sender.room_id, seq).await?;
        Ok(Some(ReplyTarget {
            message,
            failed_for,
        }))
    }

    /// `Continue`: the human delivers a `capped` message at depth 0, by the
    /// routing rules 2 to 5 with the roster of now, with the room event
    /// `Continued`. A message that is not `capped` (also one that continued
    /// already) is refused. A capped message never has a decision: the depth
    /// cap does not apply at a decision (`docs/design-m2.md`, section 5.5).
    pub(super) async fn continue_capped(
        &mut self,
        room: &RoomId,
        seq: Seq,
    ) -> Result<(PostReceipt, After), HubError> {
        let room = self.room_row(room).await?;
        if room.state == RoomState::Closed {
            return Err(HubError::InvalidRoomState { state: room.state });
        }
        let roster = self.store.members(&room.id).await?;
        let message = self.message_row(&room.id, seq).await?;
        if message.routing_state != RoutingState::Capped {
            return Err(HubError::InvalidArguments(format!(
                "message #{seq} is {}, not capped; only a capped message can continue",
                message.routing_state
            )));
        }
        let sender = roster
            .iter()
            .find(|member| member.id == message.from)
            .ok_or_else(|| HubError::MemberNotFound(message.from.clone()))?;
        let moderator = moderator_of(&roster).map(|member| member.id.clone());
        // M5 (`docs/design-m5.md`, section 16): with the gate switch on, the
        // rules of section 4.1, so that a capped message of an agent for
        // another agent goes to the gate. Issue 2.1 adds the decision of the
        // human for a message that names an active agent.
        let routing = route_again(&message, sender, &roster, moderator.as_ref(), self.gate)?;
        let recipients = members_of(&roster, &routing.recipients)?;
        let needs_human = self.store.needs_human_count(&room.id).await?;
        let mut pending = if recipients.is_empty() {
            HashMap::new()
        } else {
            self.pending_counts(&room.id).await?
        };

        let released = self
            .writer
            .release_capped(
                &room.id,
                seq,
                routing.routing_state,
                &routing.recipients,
                routing.routing_state == RoutingState::NeedsRouting,
            )
            .await?;
        tracing::debug!(room = %room.id, seq, state = %released.routing_state, "the hub continued a capped message");

        // After the commit.
        let mut after = After::default();
        after
            .events
            .push(UiEvent::MessageAppended(MessageView::from_message(
                &released,
                Vec::new(),
            )));
        self.moderation_event(&room.id, RoomEventKind::Continued { seq }, &mut after)
            .await;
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
        match released.routing_state {
            RoutingState::NeedsRouting => {
                // The timeout counts from the Continue, not from the post.
                let at = self.clock.now().saturating_add(timeout_millis(&room));
                self.deadlines.insert((at, room.id.clone(), seq));
            }
            RoutingState::NeedsHuman => {
                after.events.push(UiEvent::RoomChanged(
                    self.summary(&room, &roster, needs_human.saturating_add(1))
                        .await,
                ));
            }
            _ => {}
        }
        self.refresh_quiet(&room.id, &mut after).await;
        let receipt = PostReceipt {
            seq,
            delivered_to: recipients
                .iter()
                .map(|member| member.name.clone())
                .collect(),
            to_human: roster
                .iter()
                .any(|member| member.kind == MemberKind::Human && released.to.contains(&member.id)),
            notice_seq: None,
            waiting: None,
        };
        Ok((receipt, after))
    }

    /// `ProposeClose`: `close_room` of the moderator (`docs/design-m2.md`,
    /// section 5.8). A message of kind `result` from the moderator to the
    /// human, with the summary as its body, then the open proposal and the
    /// room event `CloseProposed`.
    ///
    /// The store writes the message and the proposal in two transactions.
    /// When the second one fails, the message stays: the hub emits it and
    /// answers the store error, and the moderator can propose again. That
    /// answer has its own log line, because the command changed the room.
    pub(super) async fn propose_close(
        &mut self,
        member: &MemberId,
        summary: String,
        reply: Reply<PostReceipt>,
    ) {
        match self.try_propose_close(member, summary).await {
            Ok(Proposal::Open(receipt, after)) => {
                self.answer("propose_close", reply, Ok((receipt, after)));
            }
            Ok(Proposal::MessageOnly(after, error)) => {
                tracing::error!(
                    member = %member,
                    %error,
                    "the store failed after the close proposal message was committed; the message stays, and the proposal is not open"
                );
                // The message is committed: show it, then answer the error.
                self.apply(after);
                let _ = reply.send(Err(error.into()));
            }
            Err(error) => self.answer("propose_close", reply, Err(error)),
        }
    }

    async fn try_propose_close(
        &mut self,
        member: &MemberId,
        summary: String,
    ) -> Result<Proposal, HubError> {
        let sender = self.member_row(member).await?;
        if sender.removed_at.is_some() {
            return Err(HubError::MemberNotFound(member.clone()));
        }
        let mut room = self.room_row(&sender.room_id).await?;
        let roster = self.store.members(&room.id).await?;
        let moderator = moderator_of(&roster).map(|member| member.id.clone());
        if moderator.as_ref() != Some(&sender.id) {
            return Err(HubError::NotModerator);
        }
        if room.state == RoomState::Closed {
            return Err(HubError::InvalidRoomState { state: room.state });
        }
        if let Some(open) = room.close_proposal {
            return Err(HubError::CloseProposalOpen(open));
        }
        let draft = MessageDraft {
            to: vec![HUMAN_MEMBER_NAME.to_owned()],
            body: summary,
            kind: Some(MessageKind::Result),
            reply_to: None,
            urgent: false,
        };
        let checked = validate_draft(&draft, &room, &sender, &roster)?;
        // Rule 3 to the human only: no delivery, and so no depth cap.
        let routing = route(&checked, moderator.as_ref(), self.gate)?;
        let depth = self.sender_depth(&sender).await?;
        let needs_human = self.store.needs_human_count(&room.id).await?;

        let message = self
            .writer
            .append_message(&checked.into_new_message(&routing, depth), &[])
            .await?;
        let mut after = After::default();
        after
            .events
            .push(UiEvent::MessageAppended(MessageView::from_message(
                &message,
                Vec::new(),
            )));
        if let Err(error) = self
            .writer
            .set_close_proposal(&room.id, Some(message.seq))
            .await
        {
            return Ok(Proposal::MessageOnly(after, error));
        }
        tracing::info!(room = %room.id, seq = message.seq, "the moderator proposed to close the room");

        // After the last commit.
        let kind = RoomEventKind::CloseProposed {
            seq: message.seq,
            by: sender.id.clone(),
        };
        self.moderation_event(&room.id, kind, &mut after).await;
        room.next_seq = message.seq.saturating_add(1);
        room.close_proposal = Some(message.seq);
        after.events.push(UiEvent::RoomChanged(
            self.summary(&room, &roster, needs_human).await,
        ));
        let receipt = PostReceipt {
            seq: message.seq,
            delivered_to: Vec::new(),
            to_human: true,
            notice_seq: None,
            waiting: None,
        };
        Ok(Proposal::Open(receipt, after))
    }

    /// `AnswerClose`: `accept: true` closes the room (the `Close` of
    /// `lifecycle.rs`, which clears the proposal), `false` clears the
    /// proposal with the room event `CloseDeclined`.
    pub(super) async fn answer_close(
        &mut self,
        room: &RoomId,
        accept: bool,
    ) -> Result<(RoomSummary, After), HubError> {
        let mut row = self.room_row(room).await?;
        let Some(seq) = row.close_proposal else {
            return Err(HubError::InvalidArguments(
                "the room has no open close proposal".into(),
            ));
        };
        if accept {
            return self.set_room_state(room, RoomAction::Close).await;
        }
        let roster = self.store.members(room).await?;
        let needs_human = self.store.needs_human_count(room).await?;
        self.writer.set_close_proposal(room, None).await?;
        tracing::info!(room = %room, seq, "the human kept the room open");

        // After the commit.
        let mut after = After::default();
        self.moderation_event(room, RoomEventKind::CloseDeclined { seq }, &mut after)
            .await;
        row.close_proposal = None;
        let summary = self.summary(&row, &roster, needs_human).await;
        after.events.push(UiEvent::RoomChanged(summary.clone()));
        Ok((summary, after))
    }

    /// After the commit of a post: a message of rule 4 gets the deadline
    /// `now + routing_timeout_secs` in `deadlines`. `now` is the time of the
    /// hub clock at the commit, which is the `created_at` of the message
    /// within the time of one write. A restart computes the deadline again
    /// from the store ([`Self::arm_deadlines`], [`wait_deadline`]).
    pub(super) fn after_post(&mut self, room: &Room, message: &Message) {
        if message.routing_state == RoutingState::NeedsRouting {
            let at = self.clock.now().saturating_add(timeout_millis(room));
            self.deadlines
                .insert((at, message.room_id.clone(), message.seq));
        }
    }

    /// After the commit of `FinishInputs`: the re-flag of PRD 7.3. At `Done`
    /// of the moderator, each `needs_routing` delivery of the inputs whose
    /// message is still undecided and has `reflagged = 0` goes back to
    /// `pending` with `reflagged = 1`. It starts no turn by itself (PRD 7.3):
    /// the pending count leaves it out and nothing wakes the moderator. The
    /// next delivery turn of the moderator holds it with the label "second
    /// time"; at the second `Done` it stays
    /// `done`, and the message waits for its deadline. `open` holds the
    /// `in_turn` deliveries of the member as they were before the finish.
    /// Returns the count of deliveries that went back to `pending`. A
    /// failure is logged.
    ///
    /// M5 (`docs/design-m5.md`, sections 4.3, 5.5 and 9.5): with the gate
    /// switch on, the store does the re-flag and the escalation in the
    /// transaction of the finish, and this hook writes nothing. It gets the
    /// rows that the finish returned (`changed`), and adds to `after` the
    /// events of their messages and one guardrail notification of the room
    /// (issue 2.1). The actor adds the wake of the moderator after a
    /// re-flag. Until issue 2.1 the gate form does nothing.
    pub(super) async fn after_finish(
        &mut self,
        member: &Member,
        inputs: &[InputId],
        outcome: InputOutcome,
        open: &[(Delivery, Message)],
        changed: &[Delivery],
        after: &mut After,
    ) -> u32 {
        if self.gate {
            let _ = (changed, after);
            return 0;
        }
        if outcome != InputOutcome::Done || !member.is_moderator || member.removed_at.is_some() {
            return 0;
        }
        let mut count: u32 = 0;
        for (delivery, _) in open {
            let of_inputs = delivery
                .input_id
                .as_ref()
                .is_some_and(|input| inputs.contains(input));
            if !of_inputs || !delivery.needs_routing || delivery.reflagged {
                continue;
            }
            match self
                .writer
                .reflag(&delivery.room_id, delivery.seq, &member.id)
                .await
            {
                Ok(true) => count = count.saturating_add(1),
                // The message is decided, or it is no longer a delivery of
                // rule 4: it stays `done`.
                Ok(false) => {}
                Err(error) => tracing::warn!(
                    room = %delivery.room_id,
                    seq = delivery.seq,
                    %error,
                    "cannot flag a message that needs routing again"
                ),
            }
        }
        if count > 0 {
            tracing::debug!(member = %member.id, count, "the hub flagged messages for the moderator again");
        }
        count
    }

    /// Arms the deadlines of the room again: at a reopen, and when
    /// `UpdateRoom` changes `routing_timeout_secs`. It reads first, and only
    /// then drops the old deadlines of the room, so a failed read keeps them.
    /// A room with no active moderator gets deadlines that are due now: its
    /// messages go to the human at once. Each other deadline follows
    /// [`wait_deadline`].
    pub(super) async fn rearm_room(&mut self, room: &Room) -> Result<(), HubError> {
        let roster = self.store.members(&room.id).await?;
        let has_moderator = moderator_of(&roster).is_some();
        let undecided: Vec<(Seq, UnixMillis)> = self
            .store
            .undecided()
            .await?
            .into_iter()
            .filter(|(room_id, _, _)| *room_id == room.id)
            .map(|(_, seq, created_at)| (seq, created_at))
            .collect();
        let deadlines = self.room_deadlines(room, has_moderator, &undecided).await;
        self.deadlines.retain(|(_, room_id, _)| *room_id != room.id);
        for (at, seq) in deadlines {
            self.deadlines.insert((at, room.id.clone(), seq));
        }
        Ok(())
    }

    /// At startup, before the first command: the deadline of each undecided
    /// message of each room that is not `closed` (`docs/design-m2.md`,
    /// sections 5.4 and 5.10). A deadline in the past fires at once. A room
    /// whose moderator is removed gets deadlines that are due now, so a crash
    /// between the remove and the escalation loses no time. A failed read is
    /// logged: the messages then wait for the human or the next start.
    pub(super) async fn arm_deadlines(&mut self) {
        let undecided = match self.store.undecided().await {
            Ok(undecided) => undecided,
            Err(error) => {
                tracing::error!(%error, "cannot read the messages that need routing; their timeout does not run");
                return;
            }
        };
        // The messages of each room, in the order of the rooms.
        let mut by_room: Vec<(RoomId, Vec<(Seq, UnixMillis)>)> = Vec::new();
        for (room_id, seq, created_at) in undecided {
            match by_room.last_mut() {
                Some((last, messages)) if *last == room_id => messages.push((seq, created_at)),
                _ => by_room.push((room_id, vec![(seq, created_at)])),
            }
        }
        for (room_id, messages) in by_room {
            let (room, has_moderator) = match self.armable_room(&room_id).await {
                Ok(Some(row)) => row,
                Ok(None) => continue,
                Err(error) => {
                    tracing::error!(room = %room_id, %error, "cannot arm the routing timeout of a room");
                    continue;
                }
            };
            for (at, seq) in self.room_deadlines(&room, has_moderator, &messages).await {
                self.deadlines.insert((at, room_id.clone(), seq));
            }
        }
    }

    /// The room for [`Self::arm_deadlines`] and `true` when it has an
    /// active moderator. `None` when the room is closed.
    async fn armable_room(&self, room: &RoomId) -> Result<Option<(Room, bool)>, HubError> {
        let row = self.room_row(room).await?;
        if row.state == RoomState::Closed {
            return Ok(None);
        }
        let roster = self.store.members(room).await?;
        let has_moderator = moderator_of(&roster).is_some();
        Ok(Some((row, has_moderator)))
    }

    /// The deadline of each of these undecided messages of the room, as
    /// `(at, seq)`. With no active moderator each one is due now. Else each
    /// one follows [`wait_deadline`] with the room events. When the read of
    /// the room events fails, the hub logs it and counts from `created_at`:
    /// the timeout then can be shorter, never longer.
    async fn room_deadlines(
        &self,
        room: &Room,
        has_moderator: bool,
        undecided: &[(Seq, UnixMillis)],
    ) -> Vec<(UnixMillis, Seq)> {
        let now = self.clock.now();
        if !has_moderator {
            return undecided.iter().map(|(seq, _)| (now, *seq)).collect();
        }
        let events = if undecided.is_empty() {
            Vec::new()
        } else {
            match self.all_room_events(&room.id).await {
                Ok(events) => events,
                Err(error) => {
                    tracing::warn!(room = %room.id, %error, "cannot read the room events; the routing timeout counts from the post");
                    Vec::new()
                }
            }
        };
        let timeout = timeout_millis(room);
        undecided
            .iter()
            .map(|(seq, created_at)| (wait_deadline(*seq, *created_at, &events, timeout), *seq))
            .collect()
    }

    /// Each room event of the room, in order.
    async fn all_room_events(&self, room: &RoomId) -> Result<Vec<RoomEvent>, HubError> {
        let mut events: Vec<RoomEvent> = Vec::new();
        loop {
            let after = events.last().map_or(0, |event| event.id);
            let page = self
                .store
                .room_events(room, Some(after), ROOM_EVENT_PAGE)
                .await?;
            let full = page.len() >= ROOM_EVENT_PAGE as usize;
            events.extend(page);
            if !full {
                return Ok(events);
            }
        }
    }

    /// At the remove of the moderator: each undecided message of the room
    /// goes to `needs_human` at once, with its events in `after`. It reads
    /// the messages first, and only then drops the deadlines of the room: a
    /// failed read keeps them, so the timer still escalates. A failed step
    /// is logged, and that message gets a deadline that is due now, so the
    /// timer tries it again.
    pub(super) async fn moderator_removed(
        &mut self,
        room: &Room,
        member: &MemberId,
        after: &mut After,
    ) -> Result<(), HubError> {
        tracing::info!(room = %room.id, member = %member, "the moderator left; its messages go to the human");
        let undecided = match self.store.undecided().await {
            Ok(undecided) => undecided,
            Err(error) => {
                tracing::error!(room = %room.id, %error, "cannot read the messages that need routing; their deadlines stay");
                return Ok(());
            }
        };
        self.deadlines.retain(|(_, room_id, _)| *room_id != room.id);
        let now = self.clock.now();
        for (room_id, seq, _) in undecided {
            if room_id != room.id {
                continue;
            }
            if let Err(error) = self.escalate(&room_id, seq, after).await {
                tracing::warn!(room = %room_id, seq, %error, "cannot send a message to the human now; the timer tries again");
                self.deadlines.insert((now, room_id, seq));
            }
        }
        Ok(())
    }

    /// The timer branch of the loop: the first deadline is due. Each due
    /// message that is still `needs_routing` goes to `needs_human`, with the
    /// room event `RoutingEscalated`, `MessageAppended` and `RoomChanged`.
    /// It removes each due deadline, so that the loop does not call it again
    /// at once. A message whose escalation fails with a store error gets a
    /// new deadline after [`ESCALATION_RETRY_MILLIS`].
    pub(super) async fn on_deadline(&mut self) {
        let now = self.clock.now();
        let mut due = Vec::new();
        while self.deadlines.first().is_some_and(|(at, _, _)| *at <= now) {
            if let Some(deadline) = self.deadlines.pop_first() {
                due.push(deadline);
            }
        }
        for (_, room, seq) in due {
            let mut after = After::default();
            match self.escalate(&room, seq, &mut after).await {
                Ok(()) => {}
                Err(
                    HubError::RoomNotFound(_)
                    | HubError::UnknownSeq(_)
                    | HubError::Store(StoreError::NotFound(_)),
                ) => {
                    tracing::warn!(room = %room, seq, "a routing deadline names no message; it is dropped");
                }
                Err(error) => {
                    tracing::warn!(room = %room, seq, %error, "cannot send a message to the human now; the timer tries again");
                    self.deadlines
                        .insert((now.saturating_add(ESCALATION_RETRY_MILLIS), room, seq));
                }
            }
            self.apply(after);
        }
    }

    /// Sets one message from `needs_routing` to `needs_human` (PRD 7.3,
    /// the timeout and the removed moderator). Nothing changes for a message
    /// in another state, or in a closed room: the reopen arms it again.
    async fn escalate(
        &mut self,
        room: &RoomId,
        seq: Seq,
        after: &mut After,
    ) -> Result<(), HubError> {
        let row = self.room_row(room).await?;
        if row.state == RoomState::Closed {
            return Ok(());
        }
        let message = self.message_row(room, seq).await?;
        if message.routing_state != RoutingState::NeedsRouting {
            return Ok(());
        }
        let roster = self.store.members(room).await?;
        let needs_human = self.store.needs_human_count(room).await?;
        let failed_for = self.failed_for(room, seq).await?;
        let changed = self
            .writer
            .set_routing_state(
                room,
                seq,
                RoutingState::NeedsRouting,
                RoutingState::NeedsHuman,
            )
            .await?;
        if !changed {
            return Ok(());
        }
        tracing::info!(room = %room, seq, "a message that needs routing went to the human");

        // After the commit.
        self.moderation_event(room, RoomEventKind::RoutingEscalated { seq }, after)
            .await;
        let escalated = Message {
            routing_state: RoutingState::NeedsHuman,
            ..message
        };
        after
            .events
            .push(UiEvent::MessageAppended(MessageView::from_message(
                &escalated, failed_for,
            )));
        after.events.push(UiEvent::RoomChanged(
            self.summary(&row, &roster, needs_human.saturating_add(1))
                .await,
        ));
        Ok(())
    }

    // ----- Reads and helpers -----

    /// One message of the room, or `UnknownSeq`.
    pub(super) async fn message_row(&self, room: &RoomId, seq: Seq) -> Result<Message, HubError> {
        if seq < 1 {
            return Err(HubError::UnknownSeq(seq));
        }
        self.store
            .messages(room, Some(seq - 1), 1, None)
            .await?
            .into_iter()
            .find(|message| message.seq == seq)
            .ok_or(HubError::UnknownSeq(seq))
    }

    /// The recipients of one message whose delivery is `failed`.
    pub(super) async fn failed_for(
        &self,
        room: &RoomId,
        seq: Seq,
    ) -> Result<Vec<MemberId>, HubError> {
        Ok(self
            .store
            .failed_deliveries(room, seq, seq)
            .await?
            .into_iter()
            .map(|(_, member)| member)
            .collect())
    }

    /// `AlreadyDecided` when the message has a decision, `NotUndecided` when
    /// its state is not `needs_routing` or `needs_human`.
    async fn check_undecided(&self, message: &Message, roster: &[Member]) -> Result<(), HubError> {
        let decisions = self
            .store
            .decisions(&message.room_id, message.seq, message.seq)
            .await?;
        if let Some(decision) = decisions.first() {
            let by = roster
                .iter()
                .find(|member| member.id == decision.decided_by)
                .map_or_else(
                    || decision.decided_by.to_string(),
                    |member| member.name.clone(),
                );
            return Err(HubError::AlreadyDecided {
                seq: message.seq,
                by,
            });
        }
        if !is_undecided(message.routing_state) {
            return Err(HubError::NotUndecided {
                seq: message.seq,
                state: message.routing_state,
            });
        }
        Ok(())
    }

    /// After the commit of a decision (a route, a dismiss, a reply): closes
    /// each `pending` `needs_routing` row of the active moderator whose
    /// message is decided (`close_decided`: `done`, no turn), and emits its
    /// new pending count. A re-flagged row waits for no claim, so without
    /// this step it stays `pending` until the next delivery of the
    /// moderator, and a remove of the moderator then fails it (review of PR
    /// #257, P2-1). A route to the moderator makes a routed row
    /// (`needs_routing = 0`), which stays. A failure is logged: the next
    /// claim of the moderator closes the rows.
    pub(super) async fn close_decided_rows(&mut self, roster: &[Member], after: &mut After) {
        let Some(moderator) = moderator_of(roster) else {
            return;
        };
        match self.writer.close_decided(&moderator.id).await {
            Ok(0) => {}
            Ok(closed) => {
                tracing::debug!(member = %moderator.id, closed, "the hub closed the rows of decided messages");
                match self.pending_of(moderator).await {
                    Ok(count) => {
                        after
                            .events
                            .push(UiEvent::MemberChanged(MemberView::from_member(
                                moderator, count,
                            )))
                    }
                    Err(error) => {
                        tracing::warn!(member = %moderator.id, %error, "cannot read the pending count of the moderator")
                    }
                }
            }
            Err(error) => {
                tracing::warn!(member = %moderator.id, %error, "cannot close the rows of decided messages; the next claim closes them")
            }
        }
    }

    /// Removes the deadline of a decided message.
    pub(super) fn forget_deadline(&mut self, room: &RoomId, seq: Seq) {
        self.deadlines
            .retain(|(_, room_id, at_seq)| !(room_id == room && *at_seq == seq));
    }

    /// Writes a room event after a commit. A failure is logged: the event is
    /// a line of the timeline, and the committed change stays.
    pub(super) async fn moderation_event(
        &mut self,
        room: &RoomId,
        kind: RoomEventKind,
        after: &mut After,
    ) {
        let name = kind.type_str();
        if let Err(error) = self.room_event(room, kind, after).await {
            tracing::warn!(room = %room, event = name, %error, "cannot write a room event");
        }
    }
}

/// `true` for the two states that a decision can change.
fn is_undecided(state: RoutingState) -> bool {
    matches!(state, RoutingState::NeedsRouting | RoutingState::NeedsHuman)
}

/// The routing timeout of a room in milliseconds (PRD 7.5).
fn timeout_millis(room: &Room) -> UnixMillis {
    UnixMillis::from(room.settings.routing_timeout_secs).saturating_mul(1000)
}

/// The deadline of one undecided message (`docs/design-m2.md`, section
/// 5.4, "Timeout"), from the room events of its room in order.
///
/// The wait starts at the post (`created_at`), or at the last `Continued`
/// event of the message. The time that the room was closed after the start
/// does not count: each `Closed` event after the start, up to the next
/// `Reopened` event, moves the deadline later. A `Closed` event with no
/// `Reopened` after it adds nothing, because a closed room has no deadlines.
/// A room event is after the post when its `at_seq` is at least the `seq`
/// of the message, and after a Continue when its ID is higher. The time
/// that the app did not run counts: nothing records it.
fn wait_deadline(
    seq: Seq,
    created_at: UnixMillis,
    events: &[RoomEvent],
    timeout: UnixMillis,
) -> UnixMillis {
    let continued = events
        .iter()
        .rev()
        .find(|event| matches!(event.kind, RoomEventKind::Continued { seq: of } if of == seq));
    let (start, after_id) = continued.map_or((created_at, 0), |event| (event.created_at, event.id));
    let mut closed_time: UnixMillis = 0;
    let mut closed_at: Option<UnixMillis> = None;
    for event in events
        .iter()
        .filter(|event| event.id > after_id && event.at_seq >= seq)
    {
        match event.kind {
            RoomEventKind::Closed => {
                closed_at.get_or_insert(event.created_at);
            }
            RoomEventKind::Reopened => {
                if let Some(at) = closed_at.take() {
                    closed_time = closed_time.saturating_add(event.created_at.saturating_sub(at));
                }
            }
            _ => {}
        }
    }
    start.saturating_add(timeout).saturating_add(closed_time)
}

/// The member that decides: the human of the room, or the member of the
/// token. A member of another room, or a removed member, is unknown.
fn decider<'a>(
    origin: &PostOrigin,
    room: &Room,
    roster: &'a [Member],
) -> Result<&'a Member, HubError> {
    let found = match origin {
        PostOrigin::Human { room: origin_room } => {
            if *origin_room != room.id {
                return Err(HubError::RoomNotFound(origin_room.clone()));
            }
            roster
                .iter()
                .find(|member| member.kind == MemberKind::Human && member.removed_at.is_none())
                .ok_or_else(|| {
                    HubError::Store(StoreError::Corrupt(format!(
                        "room {} has no human member",
                        room.id
                    )))
                })?
        }
        PostOrigin::Member(id) => roster
            .iter()
            .find(|member| member.id == *id && member.removed_at.is_none())
            .ok_or_else(|| HubError::MemberNotFound(id.clone()))?,
    };
    Ok(found)
}

/// Checks a note of a route or the reason of a dismiss: at most
/// [`MAX_NOTE_CHARS`] characters, and the body rule of `docs/design.md`,
/// section 5.3 (the check of `validate_draft`). `None` for a text with no
/// visible character.
fn check_note(
    text: &str,
    room: &Room,
    caller: &Member,
    roster: &[Member],
) -> Result<Option<String>, HubError> {
    if text.chars().count() > MAX_NOTE_CHARS {
        return Err(HubError::NoteTooLong {
            limit: MAX_NOTE_CHARS,
        });
    }
    let draft = MessageDraft {
        to: Vec::new(),
        body: text.to_owned(),
        kind: Some(MessageKind::Fyi),
        reply_to: None,
        urgent: false,
    };
    match validate_draft(&draft, room, caller, roster) {
        Ok(_) => Ok(Some(text.to_owned())),
        Err(HubError::EmptyBody) => Ok(None),
        Err(error) => Err(error),
    }
}

/// The members that a route names (`docs/design-m2.md`, section 5.4): each
/// name is an active member or `all` (each active agent), with one leading
/// `@` ignored. The sender of the message and the caller are left out, and
/// each member comes one time, in the order of the names.
fn route_targets<'a>(
    names: &[String],
    roster: &'a [Member],
    sender: &MemberId,
    caller: &MemberId,
) -> Result<Vec<&'a Member>, HubError> {
    let active: Vec<&Member> = roster
        .iter()
        .filter(|member| member.removed_at.is_none())
        .collect();
    let mut targets: Vec<&Member> = Vec::new();
    let mut add = |member: &'a Member| {
        if member.id != *sender
            && member.id != *caller
            && !targets.iter().any(|known| known.id == member.id)
        {
            targets.push(member);
        }
    };
    for raw in names {
        let name = raw.strip_prefix('@').unwrap_or(raw);
        if name == ALL_MEMBERS {
            for member in &active {
                if member.kind == MemberKind::Agent {
                    add(member);
                }
            }
            continue;
        }
        match active.iter().find(|member| member.name == name) {
            Some(member) => add(member),
            None => {
                return Err(HubError::UnknownMember {
                    name: echo(name),
                    members: active.iter().map(|member| member.name.clone()).collect(),
                });
            }
        }
    }
    if targets.is_empty() {
        return Err(HubError::NoRouteTarget);
    }
    Ok(targets)
}

/// The members of `ids`, in order.
fn members_of<'a>(roster: &'a [Member], ids: &[MemberId]) -> Result<Vec<&'a Member>, HubError> {
    ids.iter()
        .map(|id| {
            roster
                .iter()
                .find(|member| member.id == *id)
                .ok_or_else(|| HubError::MemberNotFound(id.clone()))
        })
        .collect()
}

/// A name from input, safe to repeat in an error text.
fn echo(name: &str) -> String {
    let mut chars = name.chars();
    let head: String = chars.by_ref().take(MAX_ECHOED_NAME_CHARS).collect();
    let mut text = head.escape_debug().to_string();
    if chars.next().is_some() {
        text.push_str("...");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hub::validate::fixtures::{agent, human, id, room};

    fn roster() -> Vec<Member> {
        let mut lead = agent("lead");
        lead.is_moderator = true;
        vec![lead, agent("impl"), agent("reviewer"), human()]
    }

    fn names(members: &[&Member]) -> Vec<String> {
        members.iter().map(|member| member.name.clone()).collect()
    }

    fn strings(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn a_route_leaves_out_the_sender_and_the_caller_and_expands_all() {
        let roster = roster();
        let targets = route_targets(&strings(&["all"]), &roster, &id("impl"), &id("lead")).unwrap();
        assert_eq!(names(&targets), ["reviewer"]);
        let targets = route_targets(
            &strings(&["@reviewer", "human", "reviewer"]),
            &roster,
            &id("impl"),
            &id("lead"),
        )
        .unwrap();
        assert_eq!(names(&targets), ["reviewer", "human"]);
        // The human routes to the moderator by name or with `all`.
        let targets =
            route_targets(&strings(&["all"]), &roster, &id("impl"), &id("human")).unwrap();
        assert_eq!(names(&targets), ["lead", "reviewer"]);
    }

    #[test]
    fn a_route_to_only_the_sender_and_the_caller_has_no_target() {
        let roster = roster();
        for to in [&[][..], &["impl"][..], &["lead", "@impl"][..]] {
            let error = route_targets(&strings(to), &roster, &id("impl"), &id("lead")).unwrap_err();
            assert!(matches!(error, HubError::NoRouteTarget), "{to:?}");
        }
    }

    #[test]
    fn a_route_to_an_unknown_or_removed_member_names_the_members() {
        let mut roster = roster();
        roster[2].removed_at = Some(1);
        let error =
            route_targets(&strings(&["reviewer"]), &roster, &id("impl"), &id("lead")).unwrap_err();
        assert_eq!(
            error.to_string(),
            "unknown member \"reviewer\"; members are: lead, impl, human"
        );
        let long = "x".repeat(100);
        let error = route_targets(&[long], &roster, &id("impl"), &id("lead")).unwrap_err();
        assert!(
            error
                .to_string()
                .contains(&format!("{}...", "x".repeat(48)))
        );
    }

    #[test]
    fn a_note_follows_the_body_rule_and_the_limit() {
        let roster = roster();
        let lead = &roster[0];
        let room = room(3);
        assert_eq!(
            check_note("reviewer knows billing", &room, lead, &roster).unwrap(),
            Some("reviewer knows billing".to_owned())
        );
        assert_eq!(check_note("  \n", &room, lead, &roster).unwrap(), None);
        let error = check_note(&"n".repeat(281), &room, lead, &roster).unwrap_err();
        assert!(matches!(error, HubError::NoteTooLong { limit: 280 }));
        assert!(check_note(&"n".repeat(280), &room, lead, &roster).is_ok());
        let error = check_note("a\u{1b}[2J", &room, lead, &roster).unwrap_err();
        assert!(matches!(error, HubError::InvalidArguments(_)), "{error:?}");
    }

    #[test]
    fn the_decider_is_the_human_of_the_room_or_an_active_member() {
        let mut roster = roster();
        let room = room(3);
        let human_origin = PostOrigin::Human {
            room: room.id.clone(),
        };
        assert_eq!(
            decider(&human_origin, &room, &roster).unwrap().name,
            "human"
        );
        let other = PostOrigin::Human {
            room: RoomId::from("other"),
        };
        assert!(matches!(
            decider(&other, &room, &roster),
            Err(HubError::RoomNotFound(_))
        ));
        roster[0].removed_at = Some(2);
        assert!(matches!(
            decider(&PostOrigin::Member(id("lead")), &room, &roster),
            Err(HubError::MemberNotFound(_))
        ));
    }
}
