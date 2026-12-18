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
use super::routing::{moderator_of, route, route_again, wait_reason};
use super::validate::validate_draft;
use super::{HubError, PostOrigin, Reply};
use crate::events::UiEvent;
use crate::model::{
    ALL_MEMBERS, DecisionAction, DecisionDraft, Delivery, DeliveryState, HUMAN_MEMBER_NAME,
    InputId, MAX_NOTE_CHARS, Member, MemberId, MemberKind, MemberView, Message, MessageDraft,
    MessageKind, MessageView, PostReceipt, Room, RoomAction, RoomEvent, RoomEventKind,
    RoomEventView, RoomId, RoomState, RoomSummary, RoutingDecision, RoutingState, Seq, UnixMillis,
};
use crate::store::{InputOutcome, NewDelivery, NewMessage, StoreError};
use crate::supervisor::turn_input::quote;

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
    ///
    /// With the gate switch on: [`Self::decide_gate`].
    pub(super) async fn decide(
        &mut self,
        origin: PostOrigin,
        room: &RoomId,
        seq: Seq,
        decision: DecisionDraft,
    ) -> Result<(PostReceipt, After), HubError> {
        // M5 (`docs/design-m5.md`, sections 5.3 to 5.6): the gate decision.
        if self.gate {
            return self.decide_gate(origin, room, seq, decision).await;
        }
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

        // M5 (`docs/design-m5.md`, section 9.5, switch off): the draft
        // `Redirect` runs the M2 route with the reason as the note, and
        // `Refuse` the M2 dismiss. `Allow` is a gate decision: the hub of M4
        // refuses it.
        let (decision, recipients, new_state, to_human) = match decision {
            DecisionDraft::Allow => {
                return Err(HubError::InvalidArguments(
                    "allow is a decision of the gate of M5, and the gate is off".into(),
                ));
            }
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
    ///
    /// M5 (`docs/design-m5.md`, section 16, "Continue"), with the gate switch
    /// on: the rules of section 4.1 with the roster of now. A gated message
    /// (rule 6 or rule 7) that names an active agent is the gate decision
    /// `allow` of the human ([`Self::continue_allowed`]). A gated message
    /// that names nobody goes to the gate: `needs_routing` with its gate
    /// delivery and a deadline from now, or `needs_human` with no moderator.
    /// Its receipt has `waiting`.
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
        let moderator_row = moderator_of(&roster);
        let moderator = moderator_row.map(|member| member.id.clone());
        // M5 (`docs/design-m5.md`, section 16): with the gate switch on, the
        // rules of section 4.1, so that a capped message of an agent for
        // another agent goes to the gate.
        let routing = route_again(&message, sender, &roster, moderator.as_ref(), self.gate)?;
        let gated = self.gate && is_undecided(routing.routing_state);
        // A gated message that names an active agent: Continue is the gate
        // decision `allow` of the human.
        if gated {
            let targets = allow_targets(&message, &roster, None);
            if !targets.is_empty() {
                return self
                    .continue_allowed(&room, &roster, &message, &targets)
                    .await;
            }
        }
        let wait = if gated {
            wait_reason(&routing, moderator_row)
        } else {
            None
        };
        let recipients = members_of(&roster, &routing.recipients)?;
        let needs_human = self.store.needs_human_count(&room.id).await?;
        let mut pending = if recipients.is_empty() {
            HashMap::new()
        } else {
            self.pending_counts(&room.id).await?
        };

        let (released, continued) = self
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
        // The room event `Continued` is in the transaction of the release.
        after
            .events
            .push(UiEvent::RoomEvent(RoomEventView::from_event(&continued)));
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
        // M5: a message at the gate changes the count `waiting` of the room.
        if gated && released.routing_state == RoutingState::NeedsRouting {
            after.events.push(UiEvent::RoomChanged(
                self.summary(&room, &roster, needs_human).await,
            ));
        }
        self.refresh_quiet(&room.id, &mut after).await;
        let receipt = PostReceipt {
            seq,
            // M5 (section 7.1): a message that waits has an empty
            // `delivered_to`.
            delivered_to: if wait.is_some() {
                Vec::new()
            } else {
                recipients
                    .iter()
                    .map(|member| member.name.clone())
                    .collect()
            },
            to_human: roster
                .iter()
                .any(|member| member.kind == MemberKind::Human && released.to.contains(&member.id)),
            notice_seq: None,
            waiting: wait,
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
    /// re-flag ([`Self::after_gated_finish`]).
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
            self.after_gated_finish(member, open, changed, after).await;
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
        // M5 (`docs/design-m5.md`, section 5.5): with the gate switch on, the
        // new state and the room event are one transaction.
        if self.gate {
            let written = self.writer.escalate(room, &[seq]).await?;
            // Issue 3.1: a message of the human is converted, never
            // escalated (section 13.8).
            self.after_converted(after).await;
            if written.is_empty() {
                return Ok(());
            }
            tracing::info!(room = %room, seq, "a message that needs routing went to the human");
            // After the commit: the room event of the transaction.
            push_room_events(&written, after);
        } else {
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
        }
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

/// M5: the gate (`docs/design-m5.md`, sections 4.3 and 5.3 to 5.6, and the
/// Continue row of section 16). Only the hub with the gate switch on calls
/// these methods.
impl Hub {
    /// `Decide` with the gate switch on: a gate decision `allow`, `redirect`
    /// or `refuse` of a message that waits, by the moderator or by the human
    /// (section 5.3). The first decision wins.
    ///
    /// The checks, in the order of section 5.3, each from stored rows: the
    /// caller is an active member or the human (`MemberNotFound`; the actor
    /// refused a session that was replaced, `SessionReplaced`); the room is
    /// not closed (`InvalidRoomState`); the caller is the active moderator
    /// or the human (`NotModerator`); the message is in the room
    /// (`UnknownSeq`); it has no decision (`AlreadyDecided`); it waits
    /// (`NotUndecided`; a message of the human never waits, PRD 7.2); no earlier message of its sender waits
    /// (`DecideEarlierFirst`); the reason (`NoteTooLong`, the body rule, and
    /// `ReasonRequired` for the moderator); the targets (`NothingToAllow`,
    /// `UnknownMember`, `NoRouteTarget`).
    ///
    /// Then one transaction (`HubWriter::decide_gate`): the decision row,
    /// the decision notice of a redirect or a refusal with its delivery to
    /// the sender, the deliveries, the new state, and `done` for each
    /// pending gate delivery. After the commit: the events of the decided
    /// message and of the decision notice, the counts, and a wake for each
    /// recipient and for the sender.
    pub(super) async fn decide_gate(
        &mut self,
        origin: PostOrigin,
        room: &RoomId,
        seq: Seq,
        decision: DecisionDraft,
    ) -> Result<(PostReceipt, After), HubError> {
        let room = self.room_row(room).await?;
        let roster = self.store.members(&room.id).await?;
        // 1. The caller.
        let caller = decider(&origin, &room, &roster)?;
        // 2. The room.
        if room.state == RoomState::Closed {
            return Err(HubError::InvalidRoomState { state: room.state });
        }
        // 3. The moderator or the human.
        let human = caller.kind == MemberKind::Human;
        let moderator = moderator_of(&roster);
        if !human && moderator.map(|row| &row.id) != Some(&caller.id) {
            return Err(HubError::NotModerator);
        }
        // 4 to 6. The message, no decision, and it waits. Only a message of
        // an agent waits: a message of the human is never a gate item, and
        // no decision notice goes to the human (PRD 7.2). Only a row of an
        // earlier version can hold such a message (section 13.8).
        let message = self.message_row(&room.id, seq).await?;
        self.check_undecided(&message, &roster).await?;
        if !roster
            .iter()
            .any(|member| member.id == message.from && member.kind == MemberKind::Agent)
        {
            return Err(HubError::NotUndecided {
                seq,
                state: message.routing_state,
            });
        }
        // 7. The order rule (decision P5).
        self.check_order(&message).await?;
        // 8. The reason.
        let reason = match &decision {
            DecisionDraft::Allow => None,
            DecisionDraft::Redirect { reason, .. } | DecisionDraft::Refuse { reason } => {
                match reason {
                    Some(text) => check_note(text, &room, caller, &roster)?,
                    None => None,
                }
            }
        };
        if !human && reason.is_none() && !matches!(decision, DecisionDraft::Allow) {
            return Err(HubError::ReasonRequired);
        }
        // 9. The targets.
        let (action, targets) = match &decision {
            DecisionDraft::Allow => {
                let skip = (!human).then_some(&caller.id);
                let targets = allow_targets(&message, &roster, skip);
                if targets.is_empty() {
                    return Err(HubError::NothingToAllow { seq });
                }
                (DecisionAction::Allow, targets)
            }
            DecisionDraft::Redirect { to, .. } => (
                DecisionAction::Redirect,
                route_targets(to, &roster, &message.from, &caller.id)?,
            ),
            DecisionDraft::Refuse { .. } => (DecisionAction::Refuse, Vec::new()),
        };
        let recipients: Vec<&Member> = targets
            .iter()
            .copied()
            .filter(|member| member.kind != MemberKind::Human)
            .collect();
        let to_human = action == DecisionAction::Redirect && targets.len() > recipients.len();
        let now = self.clock.now();
        let mut row = RoutingDecision {
            room_id: room.id.clone(),
            seq,
            decided_by: caller.id.clone(),
            action,
            to: targets.iter().map(|member| member.id.clone()).collect(),
            note: reason.clone(),
            decided_at: now,
            notice_seq: None,
        };
        let deliveries: Vec<NewDelivery> = recipients
            .iter()
            .map(|member| NewDelivery {
                recipient: member.id.clone(),
                routed_by: (action == DecisionAction::Redirect).then(|| caller.id.clone()),
                route_note: if action == DecisionAction::Redirect {
                    reason.clone()
                } else {
                    None
                },
            })
            .collect();
        let notice = match action {
            DecisionAction::Allow => None,
            _ => Some(NewMessage {
                room_id: room.id.clone(),
                from: caller.id.clone(),
                to: vec![message.from.clone()],
                kind: MessageKind::Decision,
                body: notice_text(&NoticeFacts {
                    action,
                    human_with_no_reason: human && reason.is_none(),
                    message: &message,
                    new: &targets,
                    roster: &roster,
                    reason: reason.as_deref(),
                })?,
                reply_to: Some(seq),
                depth: message.depth.saturating_add(1),
                urgent: false,
                routing_state: RoutingState::Addressed,
                sent_in_turn: None,
            }),
        };
        let new_state = if action == DecisionAction::Refuse {
            RoutingState::Dismissed
        } else {
            RoutingState::Routed
        };
        let failed_before = self.failed_for(&room.id, seq).await?;
        let before = self.store.deliveries(&room.id, seq).await?;
        let needs_human = self.store.needs_human_count(&room.id).await?;

        let decided = self
            .writer
            .decide_gate(&row, &deliveries, notice.as_ref(), new_state)
            .await?;
        tracing::debug!(
            room = %room.id,
            seq,
            by = %caller.id,
            action = %row.action,
            deliveries = deliveries.len(),
            "the hub committed a gate decision"
        );

        // After the commit.
        row.notice_seq = decided.notice.as_ref().map(|notice| notice.seq);
        self.forget_deadline(&room.id, seq);
        let failed_for = failed_before
            .into_iter()
            .filter(|member| !recipients.iter().any(|row| row.id == *member))
            .collect();
        let mut after = After::default();
        after.events.push(UiEvent::MessageAppended(
            MessageView::from_message(&decided.message, failed_for).with_decision(Some(&row)),
        ));
        // The members whose pending count can change: each recipient, the
        // sender (the decision notice) and the moderator (its gate
        // delivery). Each recipient and the sender get a wake.
        let mut changed: Vec<&Member> = recipients.clone();
        let mut wakes: Vec<MemberId> = recipients.iter().map(|member| member.id.clone()).collect();
        if let Some(notice) = &decided.notice {
            after
                .events
                .push(UiEvent::MessageAppended(MessageView::from_message(
                    notice,
                    Vec::new(),
                )));
            if let Some(sender) = roster.iter().find(|member| {
                member.id == message.from
                    && member.kind == MemberKind::Agent
                    && member.removed_at.is_none()
            }) {
                changed.push(sender);
                wakes.push(sender.id.clone());
            }
        }
        changed.extend(moderator);
        self.member_counts(&room.id, &changed, &mut after).await;
        for member in wakes {
            if !after.wakes.contains(&member) {
                after.wakes.push(member);
            }
        }
        let needs_human = if message.routing_state == RoutingState::NeedsHuman {
            needs_human.saturating_sub(1)
        } else {
            needs_human
        };
        let mut summary_room = room.clone();
        if let Some(notice) = &decided.notice {
            summary_room.next_seq = notice.seq.saturating_add(1);
        }
        after.events.push(UiEvent::RoomChanged(
            self.summary(&summary_room, &roster, needs_human).await,
        ));
        // A delivery to the moderator turns its `in_turn` gate delivery into
        // a `pending` row: that can free its turn slot.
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
            notice_seq: row.notice_seq,
            waiting: None,
        };
        Ok((receipt, after))
    }

    /// The Continue of a gated message that names an active agent: the gate
    /// decision `allow` of the human (`docs/design-m5.md`, section 16). The
    /// order rule of section 5.3 applies (`DecideEarlierFirst`: the message
    /// stays `capped`). One transaction (`HubWriter::continue_allowed`): the
    /// release, the decision, the deliveries and the room event `Continued`.
    async fn continue_allowed(
        &mut self,
        room: &Room,
        roster: &[Member],
        message: &Message,
        targets: &[&Member],
    ) -> Result<(PostReceipt, After), HubError> {
        self.check_order(message).await?;
        let human = roster
            .iter()
            .find(|member| member.kind == MemberKind::Human && member.removed_at.is_none())
            .ok_or_else(|| {
                HubError::Store(StoreError::Corrupt(format!(
                    "room {} has no human member",
                    room.id
                )))
            })?;
        let decision = RoutingDecision {
            room_id: room.id.clone(),
            seq: message.seq,
            decided_by: human.id.clone(),
            action: DecisionAction::Allow,
            to: targets.iter().map(|member| member.id.clone()).collect(),
            note: None,
            decided_at: self.clock.now(),
            notice_seq: None,
        };
        let deliveries: Vec<NewDelivery> = targets
            .iter()
            .map(|member| NewDelivery {
                recipient: member.id.clone(),
                routed_by: None,
                route_note: None,
            })
            .collect();
        let (released, continued) = self.writer.continue_allowed(&decision, &deliveries).await?;
        tracing::debug!(room = %room.id, seq = message.seq, "the hub continued a capped message as a decision of the human");

        // After the commit.
        let mut after = After::default();
        after.events.push(UiEvent::MessageAppended(
            MessageView::from_message(&released, Vec::new()).with_decision(Some(&decision)),
        ));
        // The room event `Continued` is in the transaction of the decision.
        after
            .events
            .push(UiEvent::RoomEvent(RoomEventView::from_event(&continued)));
        self.member_counts(&room.id, targets, &mut after).await;
        after
            .wakes
            .extend(targets.iter().map(|member| member.id.clone()));
        self.refresh_quiet(&room.id, &mut after).await;
        let receipt = PostReceipt {
            seq: message.seq,
            delivered_to: targets.iter().map(|member| member.name.clone()).collect(),
            to_human: roster
                .iter()
                .any(|member| member.kind == MemberKind::Human && released.to.contains(&member.id)),
            notice_seq: None,
            waiting: None,
        };
        Ok((receipt, after))
    }

    /// The order rule (decision P5): `DecideEarlierFirst` while an earlier
    /// message of the same sender waits. It names the first one.
    async fn check_order(&self, message: &Message) -> Result<(), HubError> {
        let waiting = self
            .store
            .waiting_of(&message.room_id, &message.from)
            .await?;
        match waiting.into_iter().find(|earlier| *earlier < message.seq) {
            Some(earlier) => Err(HubError::DecideEarlierFirst {
                seq: message.seq,
                earlier,
            }),
            None => Ok(()),
        }
    }

    /// `MemberChanged` with the pending count of now for each of these
    /// members, one time each. It reads after a commit: a failed read is
    /// logged, and the next event of the member gives the count again.
    async fn member_counts(&self, room: &RoomId, members: &[&Member], after: &mut After) {
        let counts = match self.pending_counts(room).await {
            Ok(counts) => counts,
            Err(error) => {
                tracing::warn!(room = %room, %error, "cannot read the pending counts of the room");
                return;
            }
        };
        let mut done: Vec<&MemberId> = Vec::new();
        for member in members {
            if done.contains(&&member.id) {
                continue;
            }
            done.push(&member.id);
            let count = counts.get(&member.id).copied().unwrap_or(0);
            after
                .events
                .push(UiEvent::MemberChanged(MemberView::from_member(
                    member, count,
                )));
        }
    }

    /// After the commit of `FinishInputs` with the gate switch on
    /// (`docs/design-m5.md`, sections 4.3 and 5.5). The store did the
    /// re-flag and the escalation in the transaction of the finish. This
    /// hook writes nothing: for each message that the finish sent to
    /// `needs_human` (its gate delivery ended `done` or `failed`, and the
    /// message was `needs_routing` before and is `needs_human` now), it adds
    /// the room events `RoutingEscalated` that the transaction wrote
    /// (`HubWriter::take_escalations`), the message and the counts of the
    /// room to `after`. The new count of `needs_human` in `RoomChanged` is
    /// the request for the one guardrail notification of the room
    /// (section 5.5). The actor adds the wake of the moderator after a
    /// re-flag. Each read is after the commit: a failure is logged.
    async fn after_gated_finish(
        &mut self,
        member: &Member,
        open: &[(Delivery, Message)],
        changed: &[Delivery],
        after: &mut After,
    ) {
        // The room events that the transaction of the finish wrote.
        let written = self.writer.take_escalations();
        // Issue 3.1: a message of the human is converted, never escalated
        // (section 13.8).
        self.after_converted(after).await;
        let mut escalated: Vec<Message> = Vec::new();
        for delivery in changed {
            let ended = matches!(delivery.state, DeliveryState::Done | DeliveryState::Failed);
            let waited = open.iter().any(|(row, message)| {
                row.room_id == delivery.room_id
                    && row.seq == delivery.seq
                    && message.routing_state == RoutingState::NeedsRouting
            });
            if !delivery.needs_routing || !ended || !waited {
                continue;
            }
            match self.message_row(&delivery.room_id, delivery.seq).await {
                Ok(message) if message.routing_state == RoutingState::NeedsHuman => {
                    escalated.push(message);
                }
                Ok(_) => {}
                Err(error) => {
                    tracing::warn!(room = %delivery.room_id, seq = delivery.seq, %error, "cannot read a message after a finish");
                }
            }
        }
        if escalated.is_empty() {
            return;
        }
        let room = &member.room_id;
        let seqs: Vec<Seq> = escalated.iter().map(|message| message.seq).collect();
        tracing::info!(room = %room, count = seqs.len(), "messages that the moderator did not decide went to the human");
        push_room_events(&written, after);
        for message in &escalated {
            let failed_for = match self.failed_for(room, message.seq).await {
                Ok(failed) => failed,
                Err(error) => {
                    tracing::warn!(room = %room, seq = message.seq, %error, "cannot read the failed deliveries of a message");
                    Vec::new()
                }
            };
            after
                .events
                .push(UiEvent::MessageAppended(MessageView::from_message(
                    message, failed_for,
                )));
        }
        match self.room_summary_after(room).await {
            Ok(summary) => after.events.push(UiEvent::RoomChanged(summary)),
            Err(error) => {
                tracing::warn!(room = %room, %error, "cannot read the counts of the room after a finish");
            }
        }
    }

    /// The summary of the room as the store has it now.
    async fn room_summary_after(&self, room: &RoomId) -> Result<RoomSummary, HubError> {
        let row = self.room_row(room).await?;
        self.summary_of(&row).await
    }
}

/// Adds `room://event` of each room event that a transaction wrote (the
/// time limit, a finish): the rows that the store returned, not a read of
/// the last room events.
fn push_room_events(written: &[RoomEvent], after: &mut After) {
    for event in written {
        after
            .events
            .push(UiEvent::RoomEvent(RoomEventView::from_event(event)));
    }
}

/// The targets of `allow` (`docs/design-m5.md`, section 5.3, check 9): the
/// named agents of the message that are active now, without the sender and
/// without `skip` (the moderator, when it decides: it read the message as
/// the gate item). Each one time, in the order of `to`.
fn allow_targets<'a>(
    message: &Message,
    roster: &'a [Member],
    skip: Option<&MemberId>,
) -> Vec<&'a Member> {
    let mut targets: Vec<&Member> = Vec::new();
    for id in &message.to {
        let found = roster.iter().find(|member| {
            member.id == *id
                && member.kind == MemberKind::Agent
                && member.removed_at.is_none()
                && member.id != message.from
                && Some(&member.id) != skip
        });
        if let Some(member) = found
            && !targets.iter().any(|known| known.id == member.id)
        {
            targets.push(member);
        }
    }
    targets
}

/// The decision notice texts (`docs/design-m5.md`, section 5.4).
const NOTICE_TEMPLATE: &str = include_str!("../../templates/notice.txt");

/// The facts of one decision notice.
struct NoticeFacts<'a> {
    action: DecisionAction,
    /// A decision of the human with no reason (decision 12).
    human_with_no_reason: bool,
    /// The decided message.
    message: &'a Message,
    /// The targets of a redirect.
    new: &'a [&'a Member],
    roster: &'a [Member],
    reason: Option<&'a str>,
}

/// The body of a decision notice: the text of `templates/notice.txt` for
/// the case, filled in one pass, so that a name or a reason that holds a
/// placeholder stays as it is.
fn notice_text(facts: &NoticeFacts<'_>) -> Result<String, HubError> {
    let named: Vec<&MemberId> = facts
        .message
        .to
        .iter()
        .filter(|id| **id != facts.message.from)
        .collect();
    let action = if facts.action == DecisionAction::Redirect {
        "redirect"
    } else {
        "refuse"
    };
    let key = format!(
        "{}{action}{}",
        if facts.human_with_no_reason {
            "human_"
        } else {
            ""
        },
        if named.is_empty() { "_to_nobody" } else { "" }
    );
    let template = notice_template(&key).ok_or_else(|| {
        HubError::Store(StoreError::Corrupt(format!(
            "templates/notice.txt has no text {key}"
        )))
    })?;
    let to = quoted_names(named.iter().map(|id| name_of(facts.roster, id)));
    let new = quoted_names(facts.new.iter().map(|member| member.name.clone()));
    let seq = facts.message.seq.to_string();
    let mut text = String::with_capacity(template.len() + 64);
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        text.push_str(&rest[..open]);
        let tail = &rest[open..];
        let value = [
            ("{seq}", seq.as_str()),
            ("{to}", to.as_str()),
            ("{new}", new.as_str()),
            ("{reason}", facts.reason.unwrap_or_default()),
        ]
        .into_iter()
        .find(|(token, _)| tail.starts_with(token));
        match value {
            Some((token, value)) => {
                text.push_str(value);
                rest = &tail[token.len()..];
            }
            None => {
                text.push('{');
                rest = &tail[1..];
            }
        }
    }
    text.push_str(rest);
    Ok(text)
}

/// The text of one case of `templates/notice.txt`: the line `key: text`.
fn notice_template(key: &str) -> Option<&'static str> {
    NOTICE_TEMPLATE
        .lines()
        .filter(|line| !line.starts_with('#'))
        .find_map(|line| {
            line.strip_prefix(key)
                .and_then(|rest| rest.strip_prefix(": "))
        })
}

/// The name of a member of the roster (also a removed one), or its ID.
fn name_of(roster: &[Member], id: &MemberId) -> String {
    roster
        .iter()
        .find(|member| member.id == *id)
        .map_or_else(|| id.to_string(), |member| member.name.clone())
}

/// Names as quoted strings (the escape rule of PRD 7.4), joined with ", ".
fn quoted_names(names: impl Iterator<Item = String>) -> String {
    names
        .map(|name| quote(&name))
        .collect::<Vec<_>>()
        .join(", ")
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
/// The wait starts at the post (`created_at`), at the last `Continued`
/// event of the message, or (M5) at the last set of the moderator
/// (`ModeratorSet`, `EarlierModeratorReplaced`), whichever is latest. The time that the room was closed after the start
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
    // M5 (`docs/design-m5.md`, section 5.5): also the last set of the
    // moderator starts the wait again. The latest start wins.
    let (start, after_id) = events
        .iter()
        .filter(|event| match event.kind {
            RoomEventKind::Continued { seq: of } => of == seq,
            RoomEventKind::ModeratorSet { .. } | RoomEventKind::EarlierModeratorReplaced { .. } => {
                true
            }
            _ => false,
        })
        .fold((created_at, 0), |(start, id), event| {
            if event.created_at >= start {
                (event.created_at, event.id)
            } else {
                (start, id)
            }
        });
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
    /// The texts of `templates/notice.txt` are the texts of the table of
    /// `docs/design-m5.md`, section 5.4, one for each of the eight cases.
    #[test]
    fn the_notice_template_has_each_text_of_the_design() {
        let design = include_str!("../../../docs/design-m5.md");
        let start = design.find("### 5.4 The decision notice").unwrap();
        let end = design.find("### 5.5 ").unwrap();
        let table = &design[start..end];
        let keys = [
            "refuse",
            "refuse_to_nobody",
            "redirect",
            "redirect_to_nobody",
            "human_refuse",
            "human_refuse_to_nobody",
            "human_redirect",
            "human_redirect_to_nobody",
        ];
        for key in keys {
            let text = notice_template(key).unwrap();
            assert!(table.contains(&format!("`{text}`")), "{key}: {text}");
        }
        let lines = NOTICE_TEMPLATE
            .lines()
            .filter(|line| !line.starts_with('#') && !line.is_empty())
            .count();
        assert_eq!(lines, keys.len());
    }

    fn gated(from: &str, to: &[&str]) -> Message {
        Message {
            room_id: RoomId::from("room"),
            seq: 7,
            from: id(from),
            to: to.iter().map(|name| id(name)).collect(),
            kind: MessageKind::Task,
            body: "x".into(),
            reply_to: None,
            depth: 1,
            urgent: false,
            routing_state: RoutingState::NeedsRouting,
            sent_in_turn: None,
            created_at: 0,
        }
    }

    /// The fill is one pass: a name or a reason that holds a placeholder
    /// stays as it is, and a name is quoted with the escape rule of PRD 7.4.
    #[test]
    fn the_notice_text_fills_each_placeholder_one_time() {
        let mut roster = roster();
        roster[2].name = "re\"v{to}".into();
        let message = gated("impl", &["reviewer"]);
        let new = [&roster[0]];
        let text = notice_text(&NoticeFacts {
            action: DecisionAction::Redirect,
            human_with_no_reason: false,
            message: &message,
            new: &new,
            roster: &roster,
            reason: Some("see {seq} and {new}"),
        })
        .unwrap();
        assert_eq!(
            text,
            "Your message #7 to \"re\\\"v{to}\" went to \"lead\" and not to \"re\\\"v{to}\". Reason: see {seq} and {new}"
        );
        // The sender in its own `to` is not a named member.
        let message = gated("impl", &["impl"]);
        let text = notice_text(&NoticeFacts {
            action: DecisionAction::Refuse,
            human_with_no_reason: true,
            message: &message,
            new: &[],
            roster: &roster,
            reason: None,
        })
        .unwrap();
        assert_eq!(text, "The human dismissed your message #7.");
    }

    #[test]
    fn allow_targets_are_the_active_named_agents_but_the_sender_and_the_skip() {
        let mut roster = roster();
        let message = gated("impl", &["reviewer", "lead", "human", "impl", "reviewer"]);
        let names = |targets: Vec<&Member>| -> Vec<String> {
            targets.iter().map(|member| member.name.clone()).collect()
        };
        assert_eq!(
            names(allow_targets(&message, &roster, None)),
            ["reviewer", "lead"]
        );
        assert_eq!(
            names(allow_targets(&message, &roster, Some(&id("lead")))),
            ["reviewer"]
        );
        roster[2].removed_at = Some(1);
        assert!(allow_targets(&message, &roster, Some(&id("lead"))).is_empty());
    }

    fn event(id: i64, kind: RoomEventKind, created_at: UnixMillis) -> RoomEvent {
        RoomEvent {
            id,
            room_id: RoomId::from("room"),
            at_seq: 7,
            kind,
            created_at,
        }
    }

    /// M5 (`docs/design-m5.md`, section 5.5): the wait starts at the post,
    /// at the last Continue of the message, or at the last set of the
    /// moderator, whichever is latest. The closed time after the start does
    /// not count.
    #[test]
    fn the_deadline_starts_at_the_latest_of_the_post_a_continue_and_a_set() {
        let set = |id, at| {
            event(
                id,
                RoomEventKind::ModeratorSet {
                    member: MemberId::from("m"),
                    replaced: true,
                },
                at,
            )
        };
        // The post only.
        assert_eq!(wait_deadline(7, 100, &[], 50), 150);
        // A set before the post does not count.
        assert_eq!(wait_deadline(7, 100, &[set(1, 90)], 50), 150);
        // A set after the post starts the wait again.
        assert_eq!(wait_deadline(7, 100, &[set(1, 120)], 50), 170);
        // A Continue after the set wins, and a Continue of another message
        // does not count.
        let events = [
            set(1, 120),
            event(2, RoomEventKind::Continued { seq: 7 }, 130),
            event(3, RoomEventKind::Continued { seq: 8 }, 140),
        ];
        assert_eq!(wait_deadline(7, 100, &events, 50), 180);
        // A set after the Continue wins.
        let events = [
            event(2, RoomEventKind::Continued { seq: 7 }, 130),
            set(3, 140),
        ];
        assert_eq!(wait_deadline(7, 100, &events, 50), 190);
        // The replace of a moderator of an earlier version is a set too, and
        // a close after it moves the deadline.
        let events = [
            event(
                3,
                RoomEventKind::EarlierModeratorReplaced {
                    member: MemberId::from("m"),
                    worktree_path: None,
                    branch: None,
                },
                140,
            ),
            event(4, RoomEventKind::Closed, 150),
            event(5, RoomEventKind::Reopened, 160),
        ];
        assert_eq!(wait_deadline(7, 100, &events, 50), 200);
    }
}
