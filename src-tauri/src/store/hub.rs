//! `HubWriter`: each write to `rooms`, `members`, `messages`, `deliveries`,
//! `routing_decisions` and `room_events` (`docs/design.md`, sections 3.2 and
//! 3.3; `docs/design-m2.md`, section 4.2).
//!
//! No other file of the crate writes to these six tables
//! (`tests/architecture.rs` checks it). `HubWriter` is not `Clone`, and each
//! method takes `&mut self`: only the hub task holds it.
//!
//! Each method is one transaction on the write pool. A method that fails
//! changes nothing.
//!
//! The M2 methods (`docs/design-m2.md`, section 4.2) keep the same rules:
//! `Conflict` and `NotFound` name the true cause, and a method changes only
//! the rows that the call is about.

use sqlx::{Sqlite, SqlitePool, Transaction};

use super::rows::{
    self, delivery_message_columns, member_columns, message_columns, room_columns,
    room_event_columns,
};
use super::{StoreClock, StoreError, StoreResult};
use crate::model::{
    AgentSettings, ContextRevs, DecisionAction, Delivery, DeliveryState, GATE_PREVIEW_BYTES,
    InputId, MAX_DELIVERY_ATTEMPTS, MAX_GATE_ITEMS, MAX_TURN_INPUT_BYTES, Member, MemberId,
    MemberKind, MemberState, MemberStatus, Message, MessageKind, PauseReason, Room, RoomEvent,
    RoomEventKind, RoomId, RoomSettings, RoomState, RoutingDecision, RoutingState, Seq, TurnId,
    UnixMillis,
};

/// The writer of the hub tables. [`super::Store::take_hub_writer`] gives it
/// one time.
#[derive(Debug)]
pub struct HubWriter {
    /// Each method reads in its own transaction on this pool. The hub reads
    /// the rest through [`super::Store`].
    writer: SqlitePool,
    /// Stamps `created_at` of a message.
    clock: StoreClock,
    /// M5, temporary: the switch of the gate (`docs/design-m5.md`, sections
    /// 8.2 and 9.5). Default false. `claim_deliveries`, `finish_inputs` and
    /// `recover` read it from issue 2.1. Issue 4.1 removes it.
    gate: bool,
    /// M5: the room events `RoutingEscalated` of the last committed
    /// `finish_inputs` ([`Self::take_escalations`]).
    escalations: Vec<RoomEvent>,
    /// Issue 3.1: the messages that the last committed claim, finish or
    /// `escalate` converted by section 13.8 ([`Self::take_converted`]).
    converted: Vec<(RoomId, Seq)>,
}

/// What a completed or failed turn does to the deliveries of its inputs
/// (`docs/design.md`, section 4.1, and section 10, item 7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputOutcome {
    /// `done`, with the turn ID.
    Done,
    /// Back to `pending`, and the input ID is cleared. With
    /// `count_attempt: true` one attempt is added, and the delivery is
    /// `failed` when the attempts reach `MAX_DELIVERY_ATTEMPTS`.
    Retry { count_attempt: bool },
}

/// A message to append. The hub computed the routing and the depth.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewMessage {
    pub room_id: RoomId,
    pub from: MemberId,
    /// The recipients as addressed, after the expansion of `all`.
    pub to: Vec<MemberId>,
    pub kind: MessageKind,
    pub body: String,
    pub reply_to: Option<Seq>,
    pub depth: u32,
    pub urgent: bool,
    pub routing_state: RoutingState,
    pub sent_in_turn: Option<TurnId>,
}

/// What `recover` did at startup.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RecoveryReport {
    /// Deliveries in `in_turn` that went back to `pending`.
    pub reset_to_pending: u32,
    /// Deliveries in `in_turn` that went to `failed`: at the last attempt,
    /// or of a removed member (`docs/design-m2.md`, section 5.7).
    pub failed: u32,
}

/// M5: one delivery of a gate decision (`docs/design-m5.md`, section 8.2):
/// a plain row for `allow`, a redirected row for `redirect`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewDelivery {
    pub recipient: MemberId,
    /// The decider of a redirect. `None` for `allow`.
    pub routed_by: Option<MemberId>,
    /// The reason of a redirect.
    pub route_note: Option<String>,
}

/// M5: what [`HubWriter::decide_gate`] wrote: the decided message with its
/// new state, and the decision notice of a redirect or a refusal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decided {
    pub message: Message,
    pub notice: Option<Message>,
}

/// The columns that the `RETURNING` clause of a delivery update gives. They
/// are the columns that [`rows::delivery_from_row`] reads.
macro_rules! returning_delivery {
    () => {
        " RETURNING room_id, seq, recipient, state, attempts, input_id, turn_id, \
         needs_routing, reflagged, routed_by, route_note"
    };
}

/// The SQL condition of a delivery row of the moderator whose message is
/// decided: a `needs_routing` row with a decision row. Such a row never goes
/// back to `pending` and never fails: each write that would do it (a retry,
/// `recover`, a remove) sets it `done` with no turn and no attempt, as
/// `close_decided` does (`docs/design-m2.md`, section 5.4; review of PR
/// #261). `done` is a literal, as the state literals of `read.rs`.
macro_rules! decided_routing_row {
    () => {
        "(deliveries.needs_routing = 1 AND EXISTS (SELECT 1 FROM routing_decisions rd \
          WHERE rd.room_id = deliveries.room_id AND rd.seq = deliveries.seq))"
    };
}

impl HubWriter {
    pub(super) fn new(writer: SqlitePool, clock: StoreClock) -> Self {
        Self {
            writer,
            clock,
            gate: false,
            escalations: Vec::new(),
            converted: Vec::new(),
        }
    }

    /// Issue 3.1 (`docs/design-m5.md`, section 13.8): the messages of a
    /// sender that is not an agent that the last committed
    /// `claim_deliveries`, `claim_urgent_deliveries`, `finish_inputs` or
    /// `escalate` converted to normal messages in its transaction, one time.
    /// Each of these methods clears them first, and sets them only after its
    /// commit. The hub sends `message://appended` for each one.
    pub fn take_converted(&mut self) -> Vec<(RoomId, Seq)> {
        std::mem::take(&mut self.converted)
    }

    /// M5 (`docs/design-m5.md`, sections 4.3 and 8.2): the room events
    /// `RoutingEscalated` that the last `finish_inputs` wrote in its
    /// transaction, one time. Each `finish_inputs` clears them first, and
    /// sets them only after its commit. The hub reads them after the commit
    /// of the finish, so that it emits the written rows and reads no room
    /// event again.
    pub fn take_escalations(&mut self) -> Vec<RoomEvent> {
        std::mem::take(&mut self.escalations)
    }

    /// M5, temporary (`docs/design-m5.md`, sections 8.2 and 9.5): the switch
    /// of the gate. Default false: the store rules are those of M4.
    /// `claim_deliveries`, `finish_inputs` and `recover` read it (issue 2.1).
    /// Issue 4.1 removes it.
    pub fn set_gate(&mut self, gate: bool) {
        self.gate = gate;
    }

    /// M5, temporary: the value of [`Self::set_gate`]. Issue 4.1 removes it.
    pub fn gate(&self) -> bool {
        self.gate
    }

    /// Startup. Each delivery in `in_turn` goes to `pending` with
    /// `attempts + 1`, or to `failed` at `MAX_DELIVERY_ATTEMPTS`. A delivery
    /// in `in_turn` of a removed member goes to `failed` with no attempt
    /// (`docs/design-m2.md`, section 4.2). A `needs_routing` delivery whose
    /// message is decided goes to `done` with no attempt, and the report
    /// does not count it (section 5.4). This also applies to such a delivery
    /// in `pending`, which a crash between a decision and `close_decided`
    /// leaves (issue #262). The input ID of each one is
    /// cleared. Each agent member of a room that is not closed gets the
    /// status `starting`, and each agent member of a closed room gets the
    /// status `stopped`, each with no error, no route and no hold, in the same
    /// transaction. A removed member and a human keep their status.
    ///
    /// M5 (`docs/design-m5.md`, sections 4.3, 5.5 and 10.2): with the gate
    /// switch on, a gate delivery that `recover` fails sends its undecided
    /// message to `needs_human` with the room event `RoutingEscalated`, in
    /// this transaction. With no switch: an `in_turn` gate delivery of an
    /// undecided message of a member whose session was replaced goes to
    /// `pending` with `reflagged = 0` and attempts 0, and never to `failed`.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn recover(&mut self) -> StoreResult<RecoveryReport> {
        let mut tx = rows::begin_write(&self.writer).await?;
        // A `pending` `needs_routing` delivery of a decided message: the
        // core stopped between a decision and `close_decided` (issue #262).
        // It gets no turn, so it goes to `done` as `close_decided` sets it.
        sqlx::query(concat!(
            "UPDATE deliveries SET state = ?1 WHERE state = ?2 AND ",
            decided_routing_row!()
        ))
        .bind(DeliveryState::Done.as_str())
        .bind(DeliveryState::Pending.as_str())
        .execute(&mut *tx)
        .await?;
        // M5, with no switch (`docs/design-m5.md`, sections 4.3 and 10.2):
        // an `in_turn` gate delivery of an undecided message of a member
        // whose session was replaced goes to `pending` as a new row, and
        // never to `failed`.
        let reset = sqlx::query(concat!(
            "UPDATE deliveries SET state = ?1, reflagged = 0, attempts = 0, input_id = NULL, \
               turn_id = NULL \
             WHERE state = ?2 AND needs_routing = 1 AND NOT ",
            decided_routing_row!(),
            " AND EXISTS (SELECT 1 FROM messages m WHERE m.room_id = deliveries.room_id \
                 AND m.seq = deliveries.seq AND m.routing_state IN (?3, ?4)) \
               AND EXISTS (SELECT 1 FROM members mb \
                 JOIN sessions s ON s.member_id = mb.id AND s.ended_at IS NULL \
                 WHERE mb.id = deliveries.recipient AND mb.removed_at IS NULL \
                   AND s.replace_count < mb.replace_count)"
        ))
        .bind(DeliveryState::Pending.as_str())
        .bind(DeliveryState::InTurn.as_str())
        .bind(RoutingState::NeedsRouting.as_str())
        .bind(RoutingState::NeedsHuman.as_str())
        .execute(&mut *tx)
        .await?;
        // Each expression of `SET` reads the values before the update.
        let states: Vec<(String, Seq, String, bool)> = sqlx::query_as(concat!(
            "UPDATE deliveries SET \
               state = CASE WHEN ",
            decided_routing_row!(),
            " THEN 'done' \
                 WHEN EXISTS (SELECT 1 FROM members m \
                   WHERE m.id = deliveries.recipient AND m.removed_at IS NOT NULL) THEN ?2 \
                 WHEN attempts + 1 >= ?1 THEN ?2 ELSE ?3 END, \
               attempts = CASE WHEN ",
            decided_routing_row!(),
            " THEN attempts \
                 WHEN EXISTS (SELECT 1 FROM members m \
                   WHERE m.id = deliveries.recipient AND m.removed_at IS NOT NULL) THEN attempts \
                 ELSE attempts + 1 END, \
               input_id = NULL \
             WHERE state = ?4 RETURNING room_id, seq, state, needs_routing",
        ))
        .bind(i64::from(MAX_DELIVERY_ATTEMPTS))
        .bind(DeliveryState::Failed.as_str())
        .bind(DeliveryState::Pending.as_str())
        .bind(DeliveryState::InTurn.as_str())
        .fetch_all(&mut *tx)
        .await?;

        let mut report = RecoveryReport {
            reset_to_pending: rows::count(reset.rows_affected()),
            failed: 0,
        };
        let now = self.clock.now();
        for (room, seq, state, needs_routing) in states {
            if state == DeliveryState::Failed.as_str() {
                report.failed += 1;
                // M5 (section 5.5): a gate delivery that fails sends its
                // undecided message to `needs_human`, in this transaction.
                // A message of a sender that is not an agent is converted
                // (section 13.8), never escalated. The hub reads the room
                // after its start, so no event goes out here.
                if self.gate && needs_routing {
                    escalate_message(&mut tx, &RoomId(room), seq, now, &mut Vec::new()).await?;
                }
            } else if state == DeliveryState::Pending.as_str() {
                report.reset_to_pending += 1;
            }
        }

        // An agent of a room that is not closed starts again. An agent of a
        // closed room has no process after a crash (review of PR #239).
        // M4 (`docs/design-m4.md`, section 6.3; review of PR #341, P1-2):
        // the new status keeps the stored route, so that the new actor
        // (`MachineSetup.last_route`) gives no second `RouteChanged`.
        let starting = MemberStatus::new(MemberState::Starting);
        let stopped = MemberStatus::new(MemberState::Stopped);
        sqlx::query(
            "UPDATE members SET \
               state = CASE WHEN room_id IN (SELECT id FROM rooms WHERE state = ?5) \
                 THEN ?3 ELSE ?1 END, \
               status_json = CASE \
                 WHEN json_valid(status_json) AND json_type(status_json, '$.route') = 'text' \
                 THEN json_set( \
                   CASE WHEN room_id IN (SELECT id FROM rooms WHERE state = ?5) \
                     THEN ?4 ELSE ?2 END, \
                   '$.route', json_extract(status_json, '$.route')) \
                 ELSE CASE WHEN room_id IN (SELECT id FROM rooms WHERE state = ?5) \
                   THEN ?4 ELSE ?2 END \
               END \
             WHERE kind = ?6 AND removed_at IS NULL",
        )
        .bind(starting.state.as_str())
        .bind(rows::status_json(&starting)?)
        .bind(stopped.state.as_str())
        .bind(rows::status_json(&stopped)?)
        .bind(RoomState::Closed.as_str())
        .bind(MemberKind::Agent.as_str())
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(report)
    }

    /// Writes a new room with its members, in one transaction, with each
    /// field of the rows: also the settings, the base branch, the worktree,
    /// the catch-up and the seen revisions.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Conflict`] when a room has the same name or ID,
    /// when two members have the same name or ID, when two members are the
    /// moderator, or when the `room_id` of a member is not the ID of the room.
    /// Then nothing is written.
    pub async fn create_room(&mut self, room: &Room, members: &[Member]) -> StoreResult<()> {
        if let Some(member) = members.iter().find(|member| member.room_id != room.id) {
            return Err(StoreError::Conflict(format!(
                "member {:?} ({}) has the room {}, not the new room {}",
                member.name, member.id, member.room_id, room.id
            )));
        }
        let mut tx = rows::begin_write(&self.writer).await?;
        sqlx::query(
            "INSERT INTO rooms (id, name, brief, repo_path, state, settings_json, next_seq, \
               created_at, base_branch, pause_reason, quiet, read_seq, turns_used, roster_rev, \
               brief_rev, close_proposal_seq, moderator_turns) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(room.id.as_str())
        .bind(&room.name)
        .bind(&room.brief)
        .bind(room.repo_path.as_deref())
        .bind(room.state.as_str())
        .bind(rows::settings_json(&room.settings)?)
        .bind(room.next_seq)
        .bind(room.created_at)
        .bind(room.base_branch.as_deref())
        .bind(room.pause_reason.map(|reason| reason.as_str()))
        .bind(room.quiet)
        .bind(room.read_seq)
        .bind(i64::from(room.turns_used))
        .bind(i64::from(room.roster_rev))
        .bind(i64::from(room.brief_rev))
        .bind(room.close_proposal)
        .bind(i64::from(room.moderator_turns))
        .execute(&mut *tx)
        .await
        .map_err(|error| {
            rows::write_error(
                error,
                || {
                    format!(
                        "a room with the name {:?} or the ID {} exists",
                        room.name, room.id
                    )
                },
                || format!("room {}: a row that it refers to does not exist", room.id),
            )
        })?;

        // `docs/design-m5.md`, sections 8.2 and 12.3: the roster entry of
        // each first member has the roster revision of the new room. Its
        // prompt is in the card of each other agent, so it is not new.
        for member in members {
            let mut row = member.clone();
            row.roster_at = room.roster_rev;
            insert_member(&mut tx, &row).await?;
        }

        tx.commit().await?;
        Ok(())
    }

    /// Reads and increments `rooms.next_seq`, inserts the message and one
    /// `pending` delivery for each recipient. One transaction. Each delivery
    /// gets `needs_routing = 1` when the routing state of the draft is
    /// `needs_routing` (rule 4, `docs/design-m2.md`, section 5.3).
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] when the room does not exist, or when
    /// the sender or a recipient is not a member of the room. Returns
    /// [`StoreError::Conflict`] when a recipient occurs two times. Then
    /// `next_seq` does not change and nothing is written.
    pub async fn append_message(
        &mut self,
        draft: &NewMessage,
        recipients: &[MemberId],
    ) -> StoreResult<Message> {
        let mut tx = rows::begin_write(&self.writer).await?;
        let message = insert_message(&mut tx, draft, recipients, self.clock.now()).await?;
        tx.commit().await?;
        Ok(message)
    }

    /// Sets each `pending` delivery of the member to `in_turn` with this
    /// input. Returns the deliveries with their messages, in `seq` order.
    /// Returns nothing when the room is not `running` or the member is
    /// removed. The result holds only the deliveries that this call changed:
    /// a delivery that is already `in_turn`, also with the same input ID, is
    /// not in it.
    ///
    /// One claim takes at most 64 KiB (`MAX_TURN_INPUT_BYTES`) of message bodies
    /// (`docs/design.md`, section 3.3, "Size limit"). It takes the pending
    /// deliveries in `seq` order while the sum of their body bytes stays at
    /// or below the limit, and always the first one, also when its body alone
    /// is larger. The other deliveries stay `pending` for the next claim.
    ///
    /// M5 (`docs/design-m5.md`, sections 5.2 and 10.2): with the gate switch
    /// on, the claim of a member with `is_moderator` counts a gate delivery
    /// with at most `GATE_PREVIEW_BYTES` of its body, and takes at most
    /// `MAX_GATE_ITEMS` gate deliveries, the first ones in `seq` order. It
    /// leaves each later gate delivery `pending` and goes on with the plain
    /// rows after them ([`MODERATOR_CLAIM`]). Before that, in the same
    /// transaction, it does the step of [`Self::convert_human_waiting`] for
    /// the room (issue 3.1). With no switch: the claim of a session that was
    /// replaced takes no row.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] when the member does not exist.
    pub async fn claim_deliveries(
        &mut self,
        member: &MemberId,
        input: &InputId,
    ) -> StoreResult<Vec<(Delivery, Message)>> {
        self.claim_pending(member, input, false).await
    }

    /// The body of [`Self::claim_deliveries`] and of
    /// [`Self::claim_urgent_deliveries`]. With `urgent_only`, the claim
    /// sees only the deliveries of urgent messages: the size limit counts
    /// only them, and each other delivery stays `pending`.
    async fn claim_pending(
        &mut self,
        member: &MemberId,
        input: &InputId,
        urgent_only: bool,
    ) -> StoreResult<Vec<(Delivery, Message)>> {
        self.converted.clear();
        let mut tx = rows::begin_write(&self.writer).await?;
        let facts: Option<(String, bool, bool, String)> = sqlx::query_as(
            "SELECT r.state, m.removed_at IS NOT NULL, m.is_moderator, m.room_id FROM members m \
             JOIN rooms r ON r.id = m.room_id WHERE m.id = ?",
        )
        .bind(member.as_str())
        .fetch_optional(&mut *tx)
        .await?;
        let (room_state, removed, is_moderator, room) =
            facts.ok_or_else(|| StoreError::NotFound(format!("member {member}")))?;
        let room_state: RoomState = room_state
            .parse()
            .map_err(|error| StoreError::Corrupt(format!("rooms.state: {error}")))?;
        if room_state != RoomState::Running || removed {
            return Ok(Vec::new());
        }
        // M5, with no switch (`docs/design-m5.md`, section 10.2): a session
        // that was replaced claims nothing.
        if session_replaced(&mut tx, member).await? {
            return Ok(Vec::new());
        }
        // M5, the gate switch on (section 5.2): the two limits of the claim of
        // the moderator.
        if self.gate && is_moderator {
            // Issue 3.1 (section 13.8): an undecided message of the human of
            // an earlier version becomes a normal message before the claim,
            // also when the upgrade of the room failed. So the claim never
            // gives such a message as a gate item: no decision can take it.
            let room = RoomId(room);
            let converted = convert_human_rows(&mut tx, &room).await?;
            let changed: Vec<i64> = sqlx::query_scalar(MODERATOR_CLAIM)
                .bind(DeliveryState::InTurn.as_str())
                .bind(input.as_str())
                .bind(member.as_str())
                .bind(DeliveryState::Pending.as_str())
                .bind(i64::try_from(MAX_TURN_INPUT_BYTES).unwrap_or(i64::MAX))
                .bind(urgent_only)
                .bind(i64::try_from(GATE_PREVIEW_BYTES).unwrap_or(i64::MAX))
                .bind(i64::try_from(MAX_GATE_ITEMS).unwrap_or(i64::MAX))
                .fetch_all(&mut *tx)
                .await?;
            let claimed = claimed_rows(&mut tx, &changed).await?;
            tx.commit().await?;
            self.converted = converted
                .into_iter()
                .map(|seq| (room.clone(), seq))
                .collect();
            return Ok(claimed);
        }

        // The pending deliveries in `seq` order, each with the sum of the body
        // bytes up to it. The claim takes the first one, and each next one
        // while the sum stays at or below the limit. The sum only grows, so
        // the claimed deliveries are always the first ones in `seq` order.
        let changed: Vec<i64> = sqlx::query_scalar(
            "UPDATE deliveries SET state = ?1, input_id = ?2 WHERE rowid IN ( \
               SELECT id FROM ( \
                 SELECT d.rowid AS id, ROW_NUMBER() OVER w AS n, \
                   SUM(octet_length(m.body)) OVER w AS total \
                 FROM deliveries d \
                   JOIN messages m ON m.room_id = d.room_id AND m.seq = d.seq \
                 WHERE d.recipient = ?3 AND d.state = ?4 AND (?6 = 0 OR m.urgent = 1) \
                 WINDOW w AS (ORDER BY d.room_id, d.seq ROWS UNBOUNDED PRECEDING)) \
               WHERE n = 1 OR total <= ?5) \
             RETURNING rowid",
        )
        .bind(DeliveryState::InTurn.as_str())
        .bind(input.as_str())
        .bind(member.as_str())
        .bind(DeliveryState::Pending.as_str())
        .bind(i64::try_from(MAX_TURN_INPUT_BYTES).unwrap_or(i64::MAX))
        .bind(urgent_only)
        .fetch_all(&mut *tx)
        .await?;

        let claimed = claimed_rows(&mut tx, &changed).await?;
        tx.commit().await?;
        Ok(claimed)
    }

    /// Applies the outcome to each delivery of the member in `in_turn` that
    /// these inputs carry. Returns the changed deliveries, in `seq` order. A
    /// delivery in another state does not change, so a second call for the
    /// same inputs changes nothing.
    ///
    /// - `Done` sets `done` and the turn ID. The input ID stays.
    /// - `Retry { count_attempt: true }` sets `pending`, clears the input ID
    ///   and adds one attempt. At `MAX_DELIVERY_ATTEMPTS` it sets `failed`.
    /// - `Retry { count_attempt: false }` sets `pending` and clears the input
    ///   ID. With a turn ID, it also sets `turns.counted = 0` for that turn of
    ///   the member: the turn made no progress, and the turn rate leaves it
    ///   out (`docs/design-m2.md`, section 5.5).
    /// - Each `Retry` of a removed member sets `failed` with no attempt and
    ///   clears the input ID (`docs/design-m2.md`, section 5.7).
    /// - Each `Retry` sets a `needs_routing` delivery whose message is decided
    ///   to `done`, with no attempt and no turn, and clears the input ID: the
    ///   moderator needs it no more (section 5.4). It goes neither back to
    ///   `pending` nor to `failed`.
    ///
    /// M5 (`docs/design-m5.md`, sections 4.3 and 8.2): with the gate switch
    /// on, each line of the table of section 4.3 is in this transaction
    /// ([`finish_rows`]): at `Done` a gate delivery of an undecided message
    /// goes back to `pending` with `reflagged = 1` the first time, and to
    /// `done` the second time, with its message to `needs_human` and the room
    /// event `RoutingEscalated`; a gate delivery that goes to `failed` sends
    /// its undecided message to `needs_human` in the same way. With no switch:
    /// for a session that was replaced (its open session row has a lower
    /// `replace_count` than its member row, section 10.2), each outcome
    /// returns a gate delivery of an undecided message to `pending` with
    /// `reflagged = 0` and attempts 0.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn finish_inputs(
        &mut self,
        member: &MemberId,
        inputs: &[InputId],
        turn: Option<&TurnId>,
        outcome: InputOutcome,
    ) -> StoreResult<Vec<Delivery>> {
        // The input IDs go to SQLite as one JSON array, so that the query text
        // is the same for each count of inputs.
        let inputs = rows::to_json(inputs, "input_id")?;
        self.escalations.clear();
        self.converted.clear();
        let mut tx = rows::begin_write(&self.writer).await?;
        // An unknown member has no deliveries, so it changes nothing.
        let removed: Option<bool> =
            sqlx::query_scalar("SELECT removed_at IS NOT NULL FROM members WHERE id = ?")
                .bind(member.as_str())
                .fetch_optional(&mut *tx)
                .await?;
        // M5 (`docs/design-m5.md`, sections 4.3, 8.2 and 10.2): with the gate
        // switch on, or for a session that was replaced, each row gets its
        // new state in this transaction, with the re-flag and the change of
        // its message to `needs_human`.
        let replaced = session_replaced(&mut tx, member).await?;
        if self.gate || replaced {
            let facts = FinishFacts {
                removed: removed == Some(true),
                replaced,
                gate: self.gate,
                outcome,
                turn,
                now: self.clock.now(),
            };
            let mut converted = Vec::new();
            let (mut changed, escalations) =
                finish_rows(&mut tx, member, &inputs, &facts, &mut converted).await?;
            count_no_progress(&mut tx, member, turn, outcome).await?;
            tx.commit().await?;
            self.escalations = escalations;
            self.converted = converted;
            changed.sort_by(|a, b| (&a.room_id, a.seq).cmp(&(&b.room_id, b.seq)));
            return Ok(changed);
        }
        let fail = removed == Some(true) && matches!(outcome, InputOutcome::Retry { .. });
        // Parameters ?1 to ?3 are the same in each query. ?4 and later are
        // the new values of the outcome.
        let query = match outcome {
            _ if fail => sqlx::query(concat!(
                "UPDATE deliveries SET state = CASE WHEN ",
                decided_routing_row!(),
                " THEN 'done' ELSE ?4 END, input_id = NULL \
                 WHERE recipient = ?1 AND state = ?2 \
                   AND input_id IN (SELECT value FROM json_each(?3))",
                returning_delivery!()
            )),
            InputOutcome::Done => sqlx::query(concat!(
                "UPDATE deliveries SET state = ?4, turn_id = ?5 \
                 WHERE recipient = ?1 AND state = ?2 \
                   AND input_id IN (SELECT value FROM json_each(?3))",
                returning_delivery!()
            )),
            InputOutcome::Retry {
                count_attempt: true,
            } => sqlx::query(concat!(
                "UPDATE deliveries SET \
                   state = CASE WHEN ",
                decided_routing_row!(),
                " THEN 'done' WHEN attempts + 1 >= ?4 THEN ?5 ELSE ?6 END, \
                   attempts = CASE WHEN ",
                decided_routing_row!(),
                " THEN attempts ELSE attempts + 1 END, input_id = NULL \
                 WHERE recipient = ?1 AND state = ?2 \
                   AND input_id IN (SELECT value FROM json_each(?3))",
                returning_delivery!()
            )),
            InputOutcome::Retry {
                count_attempt: false,
            } => sqlx::query(concat!(
                "UPDATE deliveries SET state = CASE WHEN ",
                decided_routing_row!(),
                " THEN 'done' ELSE ?4 END, input_id = NULL \
                 WHERE recipient = ?1 AND state = ?2 \
                   AND input_id IN (SELECT value FROM json_each(?3))",
                returning_delivery!()
            )),
        }
        .bind(member.as_str())
        .bind(DeliveryState::InTurn.as_str())
        .bind(inputs);
        let query = match outcome {
            _ if fail => query.bind(DeliveryState::Failed.as_str()),
            InputOutcome::Done => query
                .bind(DeliveryState::Done.as_str())
                .bind(turn.map(TurnId::as_str)),
            InputOutcome::Retry {
                count_attempt: true,
            } => query
                .bind(i64::from(MAX_DELIVERY_ATTEMPTS))
                .bind(DeliveryState::Failed.as_str())
                .bind(DeliveryState::Pending.as_str()),
            InputOutcome::Retry {
                count_attempt: false,
            } => query.bind(DeliveryState::Pending.as_str()),
        };
        let mut changed = query
            .fetch_all(&mut *tx)
            .await?
            .iter()
            .map(rows::delivery_from_row)
            .collect::<StoreResult<Vec<_>>>()?;
        count_no_progress(&mut tx, member, turn, outcome).await?;
        tx.commit().await?;
        changed.sort_by(|a, b| (&a.room_id, a.seq).cmp(&(&b.room_id, b.seq)));
        Ok(changed)
    }

    /// Writes the state of a room and its pause reason, and returns the room.
    /// The reason is `Some` only for `Paused`: the call writes `None` for
    /// each other state.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] when the room does not exist.
    pub async fn set_room_state(
        &mut self,
        room: &RoomId,
        state: RoomState,
        reason: Option<PauseReason>,
    ) -> StoreResult<Room> {
        let reason = if state == RoomState::Paused {
            reason
        } else {
            None
        };
        let row = sqlx::query(concat!(
            "UPDATE rooms SET state = ?, pause_reason = ? WHERE id = ? RETURNING ",
            room_columns!()
        ))
        .bind(state.as_str())
        .bind(reason.map(|reason| reason.as_str()))
        .bind(room.as_str())
        .fetch_optional(&self.writer)
        .await?
        .ok_or_else(|| StoreError::NotFound(format!("room {room}")))?;
        rows::room_from_row(&row)
    }

    /// Writes the state, the error and the route of a member.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] when the member does not exist.
    pub async fn set_member_status(
        &mut self,
        member: &MemberId,
        status: &MemberStatus,
    ) -> StoreResult<()> {
        let result = sqlx::query("UPDATE members SET state = ?, status_json = ? WHERE id = ?")
            .bind(status.state.as_str())
            .bind(rows::status_json(status)?)
            .bind(member.as_str())
            .execute(&self.writer)
            .await?;
        if result.rows_affected() == 0 {
            return Err(StoreError::NotFound(format!("member {member}")));
        }
        Ok(())
    }
}

/// The M2 writes (`docs/design-m2.md`, section 4.2).
impl HubWriter {
    /// `append_message`, plus the decision `reply` for `decision.seq` and the
    /// routing state `answered` of that message, in one transaction
    /// (`docs/design-m2.md`, section 5.3). A failure writes nothing.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Conflict`] when that message is decided or is
    /// not undecided (`needs_routing` or `needs_human`), when the action of
    /// the decision is not `reply`, or when `reply_to` of the draft is not
    /// the message of the decision. Returns [`StoreError::NotFound`] when
    /// that message or the decider does not exist in the room. The errors of
    /// [`Self::append_message`] also apply.
    pub async fn append_reply(
        &mut self,
        draft: &NewMessage,
        recipients: &[MemberId],
        decision: &RoutingDecision,
    ) -> StoreResult<Message> {
        if decision.action != DecisionAction::Reply {
            return Err(StoreError::Conflict(format!(
                "the decision of a reply has the action {}, not reply",
                decision.action
            )));
        }
        if decision.room_id != draft.room_id || draft.reply_to != Some(decision.seq) {
            return Err(StoreError::Conflict(format!(
                "the reply in room {} answers {:?}, not message {} of room {}",
                draft.room_id, draft.reply_to, decision.seq, decision.room_id
            )));
        }
        let mut tx = rows::begin_write(&self.writer).await?;
        write_decision(&mut tx, decision, RoutingState::Answered).await?;
        let message = insert_message(&mut tx, draft, recipients, self.clock.now()).await?;
        tx.commit().await?;
        Ok(message)
    }

    /// Writes a new brief (and `brief_rev + 1`) or new settings. `None`: no
    /// change of that part. Returns the room.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] when the room does not exist.
    pub async fn update_room(
        &mut self,
        room: &RoomId,
        brief: Option<&str>,
        settings: Option<&RoomSettings>,
    ) -> StoreResult<Room> {
        let settings = settings.map(rows::settings_json).transpose()?;
        let row = sqlx::query(concat!(
            "UPDATE rooms SET brief = COALESCE(?1, brief), \
               brief_rev = brief_rev + (?1 IS NOT NULL), \
               settings_json = COALESCE(?2, settings_json) \
             WHERE id = ?3 RETURNING ",
            room_columns!()
        ))
        .bind(brief)
        .bind(settings)
        .bind(room.as_str())
        .fetch_optional(&self.writer)
        .await?
        .ok_or_else(|| StoreError::NotFound(format!("room {room}")))?;
        rows::room_from_row(&row)
    }

    /// Writes the quiet flag of a room.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] when the room does not exist.
    pub async fn set_quiet(&mut self, room: &RoomId, quiet: bool) -> StoreResult<()> {
        let result = sqlx::query("UPDATE rooms SET quiet = ? WHERE id = ?")
            .bind(quiet)
            .bind(room.as_str())
            .execute(&self.writer)
            .await?;
        if result.rows_affected() == 0 {
            return Err(StoreError::NotFound(format!("room {room}")));
        }
        Ok(())
    }

    /// Moves the read `seq` of the human forward. It never moves back, and
    /// never past the last message of the room.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] when the room does not exist.
    pub async fn set_read_seq(&mut self, room: &RoomId, seq: Seq) -> StoreResult<()> {
        let result = sqlx::query(
            "UPDATE rooms SET read_seq = MAX(read_seq, MIN(?, next_seq - 1)) WHERE id = ?",
        )
        .bind(seq)
        .bind(room.as_str())
        .execute(&self.writer)
        .await?;
        if result.rows_affected() == 0 {
            return Err(StoreError::NotFound(format!("room {room}")));
        }
        Ok(())
    }

    /// Adds one delivery turn to the turn count of the room (the turn
    /// budget, PRD 7.5). Returns the new count.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] when the room does not exist.
    pub async fn add_turn_used(&mut self, room: &RoomId) -> StoreResult<u32> {
        let count: Option<i64> = sqlx::query_scalar(
            "UPDATE rooms SET turns_used = turns_used + 1 WHERE id = ? RETURNING turns_used",
        )
        .bind(room.as_str())
        .fetch_optional(&self.writer)
        .await?;
        let count = count.ok_or_else(|| StoreError::NotFound(format!("room {room}")))?;
        Ok(u32::try_from(count).unwrap_or(u32::MAX))
    }

    /// Opens (`Some`) or clears (`None`) the close proposal of a room.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] when the room does not exist, or
    /// when the message of the proposal is not a message of the room.
    pub async fn set_close_proposal(&mut self, room: &RoomId, seq: Option<Seq>) -> StoreResult<()> {
        let mut tx = rows::begin_write(&self.writer).await?;
        let result = sqlx::query("UPDATE rooms SET close_proposal_seq = ? WHERE id = ?")
            .bind(seq)
            .bind(room.as_str())
            .execute(&mut *tx)
            .await?;
        if result.rows_affected() == 0 {
            return Err(StoreError::NotFound(format!("room {room}")));
        }
        if let Some(seq) = seq {
            message_state(&mut tx, room, seq).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Inserts a late joiner, and adds 1 to `roster_rev` of its room. The
    /// store sets `joined_seq` to the next `seq` of the room, and `seen` to
    /// the revisions of the room after the change, because the first turn
    /// of the member holds the whole roster and the brief. The other fields
    /// come from `member`. Returns the room.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] when the room does not exist.
    /// Returns [`StoreError::Conflict`] when the name is taken in the room,
    /// also by a removed member, when the member is the moderator and the
    /// room has an active moderator, when the ID is taken, or when an active
    /// member adopts the same session (`one_adopter`, `docs/design-m3.md`,
    /// section 9.2).
    pub async fn add_member(&mut self, member: &Member) -> StoreResult<Room> {
        let room = &member.room_id;
        let mut tx = rows::begin_write(&self.writer).await?;
        let row = sqlx::query(concat!(
            "UPDATE rooms SET roster_rev = roster_rev + 1 WHERE id = ? RETURNING ",
            room_columns!()
        ))
        .bind(room.as_str())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| StoreError::NotFound(format!("room {room}")))?;
        let updated = rows::room_from_row(&row)?;

        let taken: Option<i64> =
            sqlx::query_scalar("SELECT 1 FROM members WHERE room_id = ? AND name = ?")
                .bind(room.as_str())
                .bind(&member.name)
                .fetch_optional(&mut *tx)
                .await?;
        if taken.is_some() {
            return Err(StoreError::Conflict(format!(
                "room {room} has a member with the name {:?}",
                member.name
            )));
        }
        if member.is_moderator {
            let moderator: Option<String> = sqlx::query_scalar(
                "SELECT name FROM members \
                 WHERE room_id = ? AND is_moderator = 1 AND removed_at IS NULL",
            )
            .bind(room.as_str())
            .fetch_optional(&mut *tx)
            .await?;
            if let Some(moderator) = moderator {
                return Err(StoreError::Conflict(format!(
                    "room {room} has the moderator {moderator:?}"
                )));
            }
        }

        let mut joiner = member.clone();
        joiner.joined_seq = updated.next_seq;
        // `docs/design-m5.md`, section 12.3: the join is a change of the
        // roster entry, so the prompt of the joiner is new for each other
        // agent.
        joiner.roster_at = updated.roster_rev;
        joiner.seen = ContextRevs {
            roster: updated.roster_rev,
            brief: updated.brief_rev,
            prompt: member.prompt_rev,
        };
        insert_member(&mut tx, &joiner).await?;
        tx.commit().await?;
        Ok(updated)
    }

    /// Sets `removed_at`, adds 1 to `roster_rev`, and sets each `pending`
    /// delivery of the member to `failed`. Returns the `seq` of each message
    /// whose delivery failed, in order. A delivery in `in_turn` stays: its
    /// turn ends with `finish_inputs`. A `pending` `needs_routing` delivery
    /// whose message is decided goes to `done`, not to `failed`, and is not
    /// in the result (`docs/design-m2.md`, section 5.4).
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] when the member does not exist, and
    /// [`StoreError::Conflict`] when it is removed. Then nothing changes.
    pub async fn remove_member(
        &mut self,
        member: &MemberId,
        at: UnixMillis,
    ) -> StoreResult<Vec<Seq>> {
        let mut tx = rows::begin_write(&self.writer).await?;
        let removed_at: Option<Option<UnixMillis>> =
            sqlx::query_scalar("SELECT removed_at FROM members WHERE id = ?")
                .bind(member.as_str())
                .fetch_optional(&mut *tx)
                .await?;
        match removed_at {
            None => return Err(StoreError::NotFound(format!("member {member}"))),
            Some(Some(at)) => {
                return Err(StoreError::Conflict(format!(
                    "member {member} is removed since {at}"
                )));
            }
            Some(None) => {}
        }
        sqlx::query("UPDATE members SET removed_at = ? WHERE id = ?")
            .bind(at)
            .bind(member.as_str())
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "UPDATE rooms SET roster_rev = roster_rev + 1 \
             WHERE id = (SELECT room_id FROM members WHERE id = ?)",
        )
        .bind(member.as_str())
        .execute(&mut *tx)
        .await?;
        let changed: Vec<(Seq, String)> = sqlx::query_as(concat!(
            "UPDATE deliveries SET state = CASE WHEN ",
            decided_routing_row!(),
            " THEN 'done' ELSE ?1 END, input_id = NULL \
             WHERE recipient = ?2 AND state = ?3 RETURNING seq, state"
        ))
        .bind(DeliveryState::Failed.as_str())
        .bind(member.as_str())
        .bind(DeliveryState::Pending.as_str())
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        let mut failed: Vec<Seq> = changed
            .into_iter()
            .filter(|(_, state)| state == DeliveryState::Failed.as_str())
            .map(|(seq, _)| seq)
            .collect();
        failed.sort_unstable();
        Ok(failed)
    }

    /// Writes the revisions that the agent has (`docs/design-m2.md`,
    /// section 7.1).
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] when the member does not exist.
    pub async fn set_seen(&mut self, member: &MemberId, seen: &ContextRevs) -> StoreResult<()> {
        let result = sqlx::query("UPDATE members SET seen_json = ? WHERE id = ?")
            .bind(rows::to_json(seen, "seen_json")?)
            .bind(member.as_str())
            .execute(&self.writer)
            .await?;
        if result.rows_affected() == 0 {
            return Err(StoreError::NotFound(format!("member {member}")));
        }
        Ok(())
    }

    /// One transaction: the decision row, the routing state of the message,
    /// and for a route one `pending` delivery for each recipient with
    /// `routed_by` and `route_note`. Returns the message. A failure writes
    /// nothing.
    ///
    /// A recipient that has a delivery of the message already (the
    /// moderator, with its `needs_routing` delivery) gets no second row: its
    /// delivery becomes the routed delivery (`docs/design-m2.md`, section
    /// 5.4). In each state (`pending`, `in_turn`, `done`, `failed`) it goes
    /// to `pending` with `needs_routing = 0`, `reflagged = 0`, no attempt,
    /// no input, no turn, `routed_by` and `route_note`. A running turn that
    /// holds it thus does not finish it, and the next claim gives it as
    /// routed work.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Conflict`] when the message is decided or is
    /// not undecided (`needs_routing` or `needs_human`), when the new state
    /// does not fit the action (route: `routed` or `capped`; dismiss:
    /// `dismissed`; a reply goes through [`Self::append_reply`]), when a
    /// decision that is not a route has recipients, when a recipient occurs
    /// two times, or when the decider or a recipient is removed. Returns
    /// [`StoreError::NotFound`] when the message, the decider or a recipient
    /// does not exist in the room.
    pub async fn decide(
        &mut self,
        decision: &RoutingDecision,
        recipients: &[MemberId],
        new_state: RoutingState,
    ) -> StoreResult<Message> {
        let fits = match decision.action {
            DecisionAction::Route => {
                matches!(new_state, RoutingState::Routed | RoutingState::Capped)
            }
            DecisionAction::Dismiss => new_state == RoutingState::Dismissed,
            // M5: a gate decision goes through `decide_gate` (issue 2.1).
            DecisionAction::Reply
            | DecisionAction::Allow
            | DecisionAction::Redirect
            | DecisionAction::Refuse => false,
        };
        if !fits {
            return Err(StoreError::Conflict(format!(
                "a decision {} cannot set the routing state {new_state}",
                decision.action
            )));
        }
        if decision.action != DecisionAction::Route && !recipients.is_empty() {
            return Err(StoreError::Conflict(format!(
                "a decision {} has no recipients",
                decision.action
            )));
        }
        ensure_distinct(recipients)?;
        let (room, seq) = (&decision.room_id, decision.seq);
        let mut tx = rows::begin_write(&self.writer).await?;
        write_decision(&mut tx, decision, new_state).await?;
        for recipient in recipients {
            ensure_active_member(&mut tx, recipient, room).await?;
        }
        route_deliveries(&mut tx, decision, recipients).await?;
        let message = read_message(&mut tx, room, seq).await?;
        tx.commit().await?;
        Ok(message)
    }

    /// Sets the routing state of a message from `from` to `to`. `false`
    /// when the message is not in `from`.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] when the message does not exist.
    pub async fn set_routing_state(
        &mut self,
        room: &RoomId,
        seq: Seq,
        from: RoutingState,
        to: RoutingState,
    ) -> StoreResult<bool> {
        let mut tx = rows::begin_write(&self.writer).await?;
        let state = message_state(&mut tx, room, seq).await?;
        if state != from {
            return Ok(false);
        }
        sqlx::query("UPDATE messages SET routing_state = ? WHERE room_id = ? AND seq = ?")
            .bind(to.as_str())
            .bind(room.as_str())
            .bind(seq)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(true)
    }

    /// Continue: depth 0, the routing state and the deliveries of a `capped`
    /// message, and the room event `Continued`, in one transaction. Each
    /// delivery gets `needs_routing`. Returns the message and the room event.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Conflict`] when the message is not `capped`,
    /// when the new state is not a state of routing rules 2 to 5
    /// (`stored_only`, `addressed`, `needs_routing`, `needs_human`), when
    /// `needs_routing` does not agree with the state (`true` only for
    /// `needs_routing`), when a recipient occurs two times, or when a
    /// recipient is removed. Returns [`StoreError::NotFound`] when the
    /// message or a recipient does not exist in the room.
    pub async fn release_capped(
        &mut self,
        room: &RoomId,
        seq: Seq,
        state: RoutingState,
        recipients: &[MemberId],
        needs_routing: bool,
    ) -> StoreResult<(Message, RoomEvent)> {
        if !matches!(
            state,
            RoutingState::StoredOnly
                | RoutingState::Addressed
                | RoutingState::NeedsRouting
                | RoutingState::NeedsHuman
        ) {
            return Err(StoreError::Conflict(format!(
                "message {seq} of room {room}: Continue cannot set the routing state {state}"
            )));
        }
        if needs_routing != (state == RoutingState::NeedsRouting) {
            return Err(StoreError::Conflict(format!(
                "message {seq} of room {room}: needs_routing {needs_routing} with the state {state}"
            )));
        }
        let mut tx = rows::begin_write(&self.writer).await?;
        let current = message_state(&mut tx, room, seq).await?;
        if current != RoutingState::Capped {
            return Err(StoreError::Conflict(format!(
                "message {seq} of room {room} is {current}, not capped"
            )));
        }
        sqlx::query(
            "UPDATE messages SET depth = 0, routing_state = ? WHERE room_id = ? AND seq = ?",
        )
        .bind(state.as_str())
        .bind(room.as_str())
        .bind(seq)
        .execute(&mut *tx)
        .await?;
        ensure_distinct(recipients)?;
        for recipient in recipients {
            ensure_active_member(&mut tx, recipient, room).await?;
        }
        insert_deliveries(&mut tx, room, seq, recipients, needs_routing).await?;
        let message = read_message(&mut tx, room, seq).await?;
        // M5 (`docs/design-m5.md`, section 5.5): the room event `Continued`
        // in this transaction. The deadline of a message at the gate starts
        // at it, also after a crash.
        let event = insert_room_event(
            &mut tx,
            room,
            &RoomEventKind::Continued { seq },
            self.clock.now(),
        )
        .await?;
        tx.commit().await?;
        Ok((message, event))
    }

    /// The re-flag: a `done` `needs_routing` delivery of the moderator back
    /// to `pending` with `reflagged = 1`, and with no input and no turn.
    /// `false` when no such delivery with `reflagged = 0` exists, when its
    /// message is not undecided (`needs_routing` or `needs_human`), or when
    /// the member is removed: no claim takes a delivery of a removed member,
    /// so it must not go back to `pending`.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn reflag(
        &mut self,
        room: &RoomId,
        seq: Seq,
        moderator: &MemberId,
    ) -> StoreResult<bool> {
        let result = sqlx::query(
            "UPDATE deliveries SET state = ?1, reflagged = 1, input_id = NULL, turn_id = NULL \
             WHERE room_id = ?2 AND seq = ?3 AND recipient = ?4 AND state = ?5 \
               AND needs_routing = 1 AND reflagged = 0 \
               AND EXISTS (SELECT 1 FROM messages m WHERE m.room_id = ?2 AND m.seq = ?3 \
                 AND m.routing_state IN (?6, ?7)) \
               AND NOT EXISTS (SELECT 1 FROM members mb WHERE mb.id = ?4 \
                 AND mb.removed_at IS NOT NULL)",
        )
        .bind(DeliveryState::Pending.as_str())
        .bind(room.as_str())
        .bind(seq)
        .bind(moderator.as_str())
        .bind(DeliveryState::Done.as_str())
        .bind(RoutingState::NeedsRouting.as_str())
        .bind(RoutingState::NeedsHuman.as_str())
        .execute(&self.writer)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Closes each `pending` `needs_routing` delivery of the member whose
    /// message has a decision: `done`, with no turn. Returns the count.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn close_decided(&mut self, member: &MemberId) -> StoreResult<u32> {
        let result = sqlx::query(
            "UPDATE deliveries SET state = ? \
             WHERE recipient = ? AND state = ? AND needs_routing = 1 \
               AND EXISTS (SELECT 1 FROM routing_decisions rd \
                 WHERE rd.room_id = deliveries.room_id AND rd.seq = deliveries.seq)",
        )
        .bind(DeliveryState::Done.as_str())
        .bind(member.as_str())
        .bind(DeliveryState::Pending.as_str())
        .execute(&self.writer)
        .await?;
        Ok(rows::count(result.rows_affected()))
    }

    /// Appends a room event with `at_seq = next_seq - 1` of the room.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] when the room does not exist.
    pub async fn append_room_event(
        &mut self,
        room: &RoomId,
        kind: &RoomEventKind,
        at: UnixMillis,
    ) -> StoreResult<RoomEvent> {
        let row: Option<(i64, Seq)> = sqlx::query_as(
            "INSERT INTO room_events (room_id, at_seq, type, payload_json, created_at) \
             SELECT id, next_seq - 1, ?, ?, ? FROM rooms WHERE id = ? \
             RETURNING id, at_seq",
        )
        .bind(kind.type_str())
        .bind(rows::room_event_payload(kind)?)
        .bind(at)
        .bind(room.as_str())
        .fetch_optional(&self.writer)
        .await?;
        let (id, at_seq) = row.ok_or_else(|| StoreError::NotFound(format!("room {room}")))?;
        Ok(RoomEvent {
            id,
            room_id: room.clone(),
            at_seq,
            kind: kind.clone(),
            created_at: at,
        })
    }
}

/// The newest `compacted` event of a member. It uses `room_events_by_room`.
pub(super) const LAST_COMPACTED: &str = concat!(
    "SELECT ",
    room_event_columns!(),
    " FROM room_events WHERE room_id = ?1 AND type = ?2 \
       AND json_extract(payload_json, '$.member') = ?3 \
     ORDER BY id DESC LIMIT 1"
);

/// The M3 writes (`docs/design-m3.md`, section 4.2).
impl HubWriter {
    /// Replaces the [`AgentSettings`] of an active agent (section 10.1). A
    /// new role or a new prompt adds `roster_rev + 1` to the room and sets
    /// `roster_at` of the member to it (M5), so that the other agents see
    /// it. A new role or a new prompt adds `prompt_rev + 1` to the
    /// member, so that the agent sees it in its `[you]` block (section
    /// 11.4). One transaction. Returns the row after the change and the
    /// room.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] when the member does not exist, and
    /// [`StoreError::Conflict`] when it is removed or is not an agent. Then
    /// nothing changes.
    pub async fn edit_member(
        &mut self,
        member: &MemberId,
        settings: &AgentSettings,
    ) -> StoreResult<(Member, Room)> {
        let mut tx = rows::begin_write(&self.writer).await?;
        let row = sqlx::query(concat!(
            "SELECT ",
            member_columns!(),
            " FROM members WHERE id = ?"
        ))
        .bind(member.as_str())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| StoreError::NotFound(format!("member {member}")))?;
        let old = rows::member_from_row(&row)?;
        if let Some(at) = old.removed_at {
            return Err(StoreError::Conflict(format!(
                "member {member} is removed since {at}"
            )));
        }
        if old.kind != MemberKind::Agent {
            return Err(StoreError::Conflict(format!(
                "member {member} is not an agent"
            )));
        }
        let new_role = settings.role != old.role;
        let new_prompt = settings.prompt != old.prompt;
        let changed = new_role || new_prompt;
        // M5 (`docs/design-m5.md`, sections 8.2 and 12.3): a new prompt also
        // adds 1 to `roster_rev`, and a new role or prompt sets `roster_at`
        // of the member to the new revision. So the other agents get the
        // prompt in their next roster update.
        let room = sqlx::query(concat!(
            "UPDATE rooms SET roster_rev = roster_rev + ? WHERE id = ? RETURNING ",
            room_columns!()
        ))
        .bind(i64::from(changed))
        .bind(old.room_id.as_str())
        .fetch_one(&mut *tx)
        .await?;
        let room = rows::room_from_row(&room)?;
        let roster_at = if changed {
            room.roster_rev
        } else {
            old.roster_at
        };
        let row = sqlx::query(concat!(
            "UPDATE members SET role = ?, prompt = ?, model = ?, effort = ?, \
               permission_preset = ?, context_policy = ?, compact_threshold = ?, \
               prompt_rev = prompt_rev + ?, roster_at = ? \
             WHERE id = ? RETURNING ",
            member_columns!()
        ))
        .bind(&settings.role)
        .bind(&settings.prompt)
        .bind(settings.model.as_deref())
        .bind(settings.effort.map(|effort| effort.as_str()))
        .bind(settings.permission_preset.as_str())
        .bind(settings.context_policy.as_str())
        .bind(f64::from(settings.compact_threshold))
        .bind(i64::from(changed))
        .bind(i64::from(roster_at))
        .bind(member.as_str())
        .fetch_one(&mut *tx)
        .await?;
        let edited = rows::member_from_row(&row)?;
        tx.commit().await?;
        Ok((edited, room))
    }

    /// `seen` := the smaller value of `seen` and `card`, for each part
    /// (section 8.5). No part goes up.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] when the member does not exist.
    pub async fn reset_seen(&mut self, member: &MemberId, card: &ContextRevs) -> StoreResult<()> {
        let mut tx = rows::begin_write(&self.writer).await?;
        let seen: Option<String> = sqlx::query_scalar("SELECT seen_json FROM members WHERE id = ?")
            .bind(member.as_str())
            .fetch_optional(&mut *tx)
            .await?;
        let seen = seen.ok_or_else(|| StoreError::NotFound(format!("member {member}")))?;
        let seen: ContextRevs = rows::parse_json(&seen, "seen_json")?;
        let lower = ContextRevs {
            roster: seen.roster.min(card.roster),
            brief: seen.brief.min(card.brief),
            prompt: seen.prompt.min(card.prompt),
        };
        if lower != seen {
            sqlx::query("UPDATE members SET seen_json = ? WHERE id = ?")
                .bind(rows::to_json(&lower, "seen_json")?)
                .bind(member.as_str())
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Writes `after_tokens` into the newest `Compacted` event of the
    /// member, when that event has none (section 8.3, step 5). Returns the
    /// changed event. `None` when the member has no `Compacted` event, or
    /// when its newest one has `after_tokens`: an older event never gets a
    /// later value.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] when the member does not exist.
    pub async fn measure_compaction(
        &mut self,
        member: &MemberId,
        after: u64,
    ) -> StoreResult<Option<RoomEvent>> {
        let mut tx = rows::begin_write(&self.writer).await?;
        let room: Option<String> = sqlx::query_scalar("SELECT room_id FROM members WHERE id = ?")
            .bind(member.as_str())
            .fetch_optional(&mut *tx)
            .await?;
        let room = room.ok_or_else(|| StoreError::NotFound(format!("member {member}")))?;
        let row = sqlx::query(LAST_COMPACTED)
            .bind(&room)
            .bind("compacted")
            .bind(member.as_str())
            .fetch_optional(&mut *tx)
            .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let mut event = rows::room_event_from_row(&row)?;
        let RoomEventKind::Compacted { after_tokens, .. } = &mut event.kind else {
            return Err(StoreError::Corrupt(format!(
                "room event {} has the type compacted and another payload",
                event.id
            )));
        };
        if after_tokens.is_some() {
            return Ok(None);
        }
        *after_tokens = Some(after);
        sqlx::query("UPDATE room_events SET payload_json = ? WHERE id = ?")
            .bind(rows::room_event_payload(&event.kind)?)
            .bind(event.id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(Some(event))
    }
}

/// Inserts one member row with each field of `member`.
async fn insert_member(tx: &mut Transaction<'static, Sqlite>, member: &Member) -> StoreResult<()> {
    let room = &member.room_id;
    sqlx::query(
        "INSERT INTO members (id, room_id, name, kind, role, is_moderator, provider, \
           model, effort, prompt, permission_preset, launch_env, cwd, state, \
           status_json, joined_seq, removed_at, worktree_path, branch, catch_up_json, \
           seen_json, context_policy, compact_threshold, prompt_rev, adopt_session, \
           roster_at, replace_count) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(member.id.as_str())
    .bind(room.as_str())
    .bind(&member.name)
    .bind(member.kind.as_str())
    .bind(&member.role)
    .bind(member.is_moderator)
    .bind(member.provider.as_ref().map(|provider| provider.as_str()))
    .bind(member.model.as_deref())
    .bind(member.effort.map(|effort| effort.as_str()))
    .bind(&member.prompt)
    .bind(member.permission_preset.map(|preset| preset.as_str()))
    .bind(member.launch_env.as_str())
    .bind(member.cwd.as_deref())
    .bind(member.status.state.as_str())
    .bind(rows::status_json(&member.status)?)
    .bind(member.joined_seq)
    .bind(member.removed_at)
    .bind(member.worktree_path.as_deref())
    .bind(member.branch.as_deref())
    .bind(rows::to_json(&member.catch_up, "catch_up_json")?)
    .bind(rows::to_json(&member.seen, "seen_json")?)
    .bind(member.context_policy.as_str())
    .bind(f64::from(member.compact_threshold))
    .bind(member.prompt_rev)
    .bind(member.adopt_session.as_ref().map(|session| session.as_str()))
    .bind(member.roster_at)
    .bind(member.replace_count)
    .execute(&mut **tx)
    .await
    .map_err(|error| {
        rows::write_error(
            error,
            || {
                format!(
                    "member {:?} ({}) of room {room}: the name, the ID, the moderator or the adopted session is not unique",
                    member.name, member.id
                )
            },
            || format!("member {:?} ({}): room {room} does not exist", member.name, member.id),
        )
    })?;
    Ok(())
}

/// [`StoreError::NotFound`] when the member is not a member of the room, and
/// [`StoreError::Conflict`] when it is removed. A removed member receives and
/// decides nothing (`docs/design-m2.md`, sections 4.2 and 5.7).
async fn ensure_active_member(
    tx: &mut Transaction<'static, Sqlite>,
    member: &MemberId,
    room: &RoomId,
) -> StoreResult<()> {
    let removed_at: Option<Option<UnixMillis>> =
        sqlx::query_scalar("SELECT removed_at FROM members WHERE id = ? AND room_id = ?")
            .bind(member.as_str())
            .bind(room.as_str())
            .fetch_optional(&mut **tx)
            .await?;
    match removed_at {
        None => Err(StoreError::NotFound(format!(
            "member {member} in room {room}"
        ))),
        Some(Some(at)) => Err(StoreError::Conflict(format!(
            "member {member} of room {room} is removed since {at}"
        ))),
        Some(None) => Ok(()),
    }
}

/// [`StoreError::Conflict`] when a recipient occurs two times.
fn ensure_distinct(recipients: &[MemberId]) -> StoreResult<()> {
    let mut seen = std::collections::BTreeSet::new();
    match recipients.iter().find(|recipient| !seen.insert(*recipient)) {
        Some(recipient) => Err(StoreError::Conflict(format!(
            "recipient {recipient} occurs two times"
        ))),
        None => Ok(()),
    }
}

/// The body of [`HubWriter::append_message`] in a transaction of the caller.
/// `now` is the `created_at` of the message.
async fn insert_message(
    tx: &mut Transaction<'static, Sqlite>,
    draft: &NewMessage,
    recipients: &[MemberId],
    now: UnixMillis,
) -> StoreResult<Message> {
    let room = &draft.room_id;

    let seq: Option<Seq> = sqlx::query_scalar(
        "UPDATE rooms SET next_seq = next_seq + 1 WHERE id = ? RETURNING next_seq - 1",
    )
    .bind(room.as_str())
    .fetch_optional(&mut **tx)
    .await?;
    let seq = seq.ok_or_else(|| StoreError::NotFound(format!("room {room}")))?;

    // The sender must be a member of the room. The bus and the hub refuse a
    // removed sender (`docs/design.md`, section 5.1), so the store does not
    // check `removed_at` for it.
    let sender: Option<i64> =
        sqlx::query_scalar("SELECT 1 FROM members WHERE id = ? AND room_id = ?")
            .bind(draft.from.as_str())
            .bind(room.as_str())
            .fetch_optional(&mut **tx)
            .await?;
    if sender.is_none() {
        return Err(StoreError::NotFound(format!(
            "member {} in room {room}",
            draft.from
        )));
    }
    for recipient in recipients {
        ensure_active_member(tx, recipient, room).await?;
    }

    let message = Message {
        room_id: room.clone(),
        seq,
        from: draft.from.clone(),
        to: draft.to.clone(),
        kind: draft.kind,
        body: draft.body.clone(),
        reply_to: draft.reply_to,
        depth: draft.depth,
        urgent: draft.urgent,
        routing_state: draft.routing_state,
        sent_in_turn: draft.sent_in_turn.clone(),
        created_at: now,
    };

    sqlx::query(
        "INSERT INTO messages (room_id, seq, from_member, to_json, kind, body, reply_to, \
           depth, urgent, routing_state, sent_in_turn, created_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(message.room_id.as_str())
    .bind(message.seq)
    .bind(message.from.as_str())
    .bind(rows::to_json(&message.to, "to_json")?)
    .bind(message.kind.as_str())
    .bind(&message.body)
    .bind(message.reply_to)
    .bind(i64::from(message.depth))
    .bind(message.urgent)
    .bind(message.routing_state.as_str())
    .bind(message.sent_in_turn.as_ref().map(TurnId::as_str))
    .bind(message.created_at)
    .execute(&mut **tx)
    .await
    .map_err(|error| {
        rows::write_error(
            error,
            || format!("message {seq} of room {room} exists"),
            || format!("message {seq} of room {room}: the message of reply_to does not exist"),
        )
    })?;

    let needs_routing = draft.routing_state == RoutingState::NeedsRouting;
    insert_deliveries(tx, room, seq, recipients, needs_routing).await?;
    Ok(message)
}

/// Inserts one `pending` delivery of the message for each recipient. The
/// caller checks that each recipient is a member of the room.
async fn insert_deliveries(
    tx: &mut Transaction<'static, Sqlite>,
    room: &RoomId,
    seq: Seq,
    recipients: &[MemberId],
    needs_routing: bool,
) -> StoreResult<()> {
    for recipient in recipients {
        sqlx::query(
            "INSERT INTO deliveries (room_id, seq, recipient, state, needs_routing) \
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(room.as_str())
        .bind(seq)
        .bind(recipient.as_str())
        .bind(DeliveryState::Pending.as_str())
        .bind(needs_routing)
        .execute(&mut **tx)
        .await
        .map_err(|error| {
            rows::write_error(
                error,
                || format!("message {seq} of room {room}: recipient {recipient} has a delivery"),
                || format!("message {seq} of room {room}: recipient {recipient} does not exist"),
            )
        })?;
    }
    Ok(())
}

/// The deliveries of a route ([`HubWriter::decide`]): a new `pending` row for
/// each recipient, or the existing row of the recipient made into the routed
/// delivery. The caller checks the recipients.
async fn route_deliveries(
    tx: &mut Transaction<'static, Sqlite>,
    decision: &RoutingDecision,
    recipients: &[MemberId],
) -> StoreResult<()> {
    let (room, seq) = (&decision.room_id, decision.seq);
    for recipient in recipients {
        // An existing row is a new routed delivery in each state. An
        // `in_turn` row leaves its input, so the finish of the running turn
        // does not touch it, and the next claim takes it.
        sqlx::query(
            "INSERT INTO deliveries (room_id, seq, recipient, state, needs_routing, routed_by, \
               route_note) VALUES (?1, ?2, ?3, ?4, 0, ?5, ?6) \
             ON CONFLICT (room_id, seq, recipient) DO UPDATE SET \
               state = excluded.state, needs_routing = 0, reflagged = 0, attempts = 0, \
               input_id = NULL, turn_id = NULL, \
               routed_by = excluded.routed_by, route_note = excluded.route_note",
        )
        .bind(room.as_str())
        .bind(seq)
        .bind(recipient.as_str())
        .bind(DeliveryState::Pending.as_str())
        .bind(decision.decided_by.as_str())
        .bind(decision.note.as_deref())
        .execute(&mut **tx)
        .await
        .map_err(|error| {
            rows::write_error(
                error,
                || {
                    format!(
                        "message {seq} of room {room}: the delivery to {recipient} is not unique"
                    )
                },
                || format!("message {seq} of room {room}: recipient {recipient} does not exist"),
            )
        })?;
    }
    Ok(())
}

/// The shape of a call of [`HubWriter::decide_gate`]: see its documentation.
fn check_gate_decision(
    decision: &RoutingDecision,
    deliveries: &[NewDelivery],
    notice: Option<&NewMessage>,
    new_state: RoutingState,
) -> StoreResult<()> {
    let by = &decision.decided_by;
    let fits = match decision.action {
        DecisionAction::Allow => {
            new_state == RoutingState::Routed
                && notice.is_none()
                && deliveries
                    .iter()
                    .all(|delivery| delivery.routed_by.is_none())
        }
        DecisionAction::Redirect => {
            new_state == RoutingState::Routed
                && notice.is_some()
                && deliveries
                    .iter()
                    .all(|delivery| delivery.routed_by.as_ref() == Some(by))
        }
        DecisionAction::Refuse => {
            new_state == RoutingState::Dismissed && notice.is_some() && deliveries.is_empty()
        }
        DecisionAction::Route | DecisionAction::Reply | DecisionAction::Dismiss => false,
    };
    let notice_fits = notice.is_none_or(|draft| {
        draft.room_id == decision.room_id
            && draft.from == *by
            && draft.kind == MessageKind::Decision
            && draft.reply_to == Some(decision.seq)
            && draft.routing_state == RoutingState::Addressed
    });
    if !fits || !notice_fits {
        return Err(StoreError::Conflict(format!(
            "a gate decision {} of message {} of room {} with the state {new_state}, {} deliveries \
             and {} decision notice does not fit",
            decision.action,
            decision.seq,
            decision.room_id,
            deliveries.len(),
            if notice.is_some() { "a" } else { "no" }
        )));
    }
    Ok(())
}

/// [`StoreError::Conflict`] when the member of the room is not an agent
/// (also a removed one), [`StoreError::NotFound`] when it does not exist.
async fn ensure_agent(
    tx: &mut Transaction<'static, Sqlite>,
    member: &MemberId,
    room: &RoomId,
) -> StoreResult<()> {
    let kind: Option<String> =
        sqlx::query_scalar("SELECT kind FROM members WHERE id = ? AND room_id = ?")
            .bind(member.as_str())
            .bind(room.as_str())
            .fetch_optional(&mut **tx)
            .await?;
    match kind {
        Some(kind) if kind == MemberKind::Agent.as_str() => Ok(()),
        Some(kind) => Err(StoreError::Conflict(format!(
            "a decision notice of room {room} cannot go to member {member} of the kind {kind}"
        ))),
        None => Err(StoreError::NotFound(format!(
            "member {member} of room {room}"
        ))),
    }
}

/// `true` when the member is an active agent of the room.
async fn is_active_agent(
    tx: &mut Transaction<'static, Sqlite>,
    member: &MemberId,
    room: &RoomId,
) -> StoreResult<bool> {
    let found: Option<i64> = sqlx::query_scalar(
        "SELECT 1 FROM members WHERE id = ? AND room_id = ? AND kind = ? AND removed_at IS NULL",
    )
    .bind(member.as_str())
    .bind(room.as_str())
    .bind(MemberKind::Agent.as_str())
    .fetch_optional(&mut **tx)
    .await?;
    Ok(found.is_some())
}

/// M5 (`docs/design-m5.md`, section 5.2): the claim of the moderator with
/// the gate switch on. The binds of the M1 claim (?1 to ?6), then
/// `GATE_PREVIEW_BYTES` (?7) and `MAX_GATE_ITEMS` (?8).
///
/// The inner query numbers the gate deliveries (`needs_routing = 1`) of the
/// member in `seq` order (`gates`), and counts a gate delivery with at most
/// ?7 bytes of its body. The middle query leaves out each gate delivery after
/// the first ?8, so the claim goes on with the plain rows after them. The
/// outer query is the byte limit of the M1 claim: the first row, and each
/// next row while the sum stays at or below the limit.
const MODERATOR_CLAIM: &str = "UPDATE deliveries SET state = ?1, input_id = ?2 WHERE rowid IN ( \
       SELECT id FROM ( \
         SELECT id, ROW_NUMBER() OVER w AS n, SUM(bytes) OVER w AS total FROM ( \
           SELECT d.rowid AS id, d.room_id AS room_id, d.seq AS seq, \
             d.needs_routing AS gate, \
             CASE WHEN d.needs_routing = 1 THEN MIN(octet_length(m.body), ?7) \
               ELSE octet_length(m.body) END AS bytes, \
             SUM(d.needs_routing) OVER (ORDER BY d.room_id, d.seq ROWS UNBOUNDED PRECEDING) \
               AS gates \
           FROM deliveries d \
             JOIN messages m ON m.room_id = d.room_id AND m.seq = d.seq \
           WHERE d.recipient = ?3 AND d.state = ?4 AND (?6 = 0 OR m.urgent = 1)) \
         WHERE gate = 0 OR gates <= ?8 \
         WINDOW w AS (ORDER BY room_id, seq ROWS UNBOUNDED PRECEDING)) \
       WHERE n = 1 OR total <= ?5) \
     RETURNING rowid";

/// The deliveries of a claim with their messages, in `seq` order.
async fn claimed_rows(
    tx: &mut Transaction<'static, Sqlite>,
    changed: &[i64],
) -> StoreResult<Vec<(Delivery, Message)>> {
    sqlx::query(concat!(
        "SELECT ",
        delivery_message_columns!(),
        " FROM deliveries d JOIN messages m ON m.room_id = d.room_id AND m.seq = d.seq \
         WHERE d.rowid IN (SELECT value FROM json_each(?)) ORDER BY d.room_id, d.seq"
    ))
    .bind(rows::to_json(changed, "rowid")?)
    .fetch_all(&mut **tx)
    .await?
    .iter()
    .map(rows::delivery_and_message_from_row)
    .collect()
}

/// A turn whose input returns with no attempt made no progress (a rate
/// limit, a stop): the turn rate leaves it out (`docs/design-m2.md`, section
/// 5.5). The supervisor writes the row, so it can be missing.
async fn count_no_progress(
    tx: &mut Transaction<'static, Sqlite>,
    member: &MemberId,
    turn: Option<&TurnId>,
    outcome: InputOutcome,
) -> StoreResult<()> {
    if let (
        Some(turn),
        InputOutcome::Retry {
            count_attempt: false,
        },
    ) = (turn, outcome)
    {
        sqlx::query("UPDATE turns SET counted = 0 WHERE id = ? AND member_id = ?")
            .bind(turn.as_str())
            .bind(member.as_str())
            .execute(&mut **tx)
            .await?;
    }
    Ok(())
}

/// M5 (`docs/design-m5.md`, section 10.2): `true` when the member runs a
/// session that was replaced: its open session row has a lower
/// `replace_count` than its member row. A member with no open session row,
/// and a removed member, is not replaced by this rule: the same rule as the
/// reset of `recover`.
async fn session_replaced(
    tx: &mut Transaction<'static, Sqlite>,
    member: &MemberId,
) -> StoreResult<bool> {
    let replaced: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM members mb \
           JOIN sessions s ON s.member_id = mb.id AND s.ended_at IS NULL \
           WHERE mb.id = ? AND mb.removed_at IS NULL AND s.replace_count < mb.replace_count)",
    )
    .bind(member.as_str())
    .fetch_one(&mut **tx)
    .await?;
    Ok(replaced)
}

/// Appends a room event with `at_seq = next_seq - 1` of the room, in the
/// transaction of the caller. Returns the written row.
async fn insert_room_event(
    tx: &mut Transaction<'static, Sqlite>,
    room: &RoomId,
    kind: &RoomEventKind,
    at: UnixMillis,
) -> StoreResult<RoomEvent> {
    let row: Option<(i64, Seq)> = sqlx::query_as(
        "INSERT INTO room_events (room_id, at_seq, type, payload_json, created_at) \
         SELECT id, next_seq - 1, ?, ?, ? FROM rooms WHERE id = ? \
         RETURNING id, at_seq",
    )
    .bind(kind.type_str())
    .bind(rows::room_event_payload(kind)?)
    .bind(at)
    .bind(room.as_str())
    .fetch_optional(&mut **tx)
    .await?;
    let (id, at_seq) = row.ok_or_else(|| StoreError::NotFound(format!("room {room}")))?;
    Ok(RoomEvent {
        id,
        room_id: room.clone(),
        at_seq,
        kind: kind.clone(),
        created_at: at,
    })
}

/// M5 (`docs/design-m5.md`, sections 4.3 and 5.5): a message in
/// `needs_routing` with no decision goes to `needs_human`, with the room
/// event `RoutingEscalated`, in the transaction of the caller. Returns the
/// written room event, or `None` when the message is in another state or has
/// a decision: then nothing changes.
///
/// Issue 3.1 (section 13.8): a message of a sender that is not an agent is
/// never escalated. A message of the human of an earlier version that is
/// still undecided (its upgrade failed) is converted to a normal message
/// here, and its seq goes into `converted`. So no path sends a message of
/// the human to "waits for you".
async fn escalate_message(
    tx: &mut Transaction<'static, Sqlite>,
    room: &RoomId,
    seq: Seq,
    at: UnixMillis,
    converted: &mut Vec<(RoomId, Seq)>,
) -> StoreResult<Option<RoomEvent>> {
    let of_agent: Option<bool> = sqlx::query_scalar(
        "SELECT s.kind = 'agent' FROM messages m JOIN members s ON s.id = m.from_member \
         WHERE m.room_id = ? AND m.seq = ?",
    )
    .bind(room.as_str())
    .bind(seq)
    .fetch_optional(&mut **tx)
    .await?;
    if of_agent == Some(false) {
        if convert_message(tx, room, seq).await? {
            converted.push((room.clone(), seq));
        }
        return Ok(None);
    }
    let result = sqlx::query(
        "UPDATE messages SET routing_state = ?1 \
         WHERE room_id = ?2 AND seq = ?3 AND routing_state = ?4 \
           AND NOT EXISTS (SELECT 1 FROM routing_decisions rd \
             WHERE rd.room_id = ?2 AND rd.seq = ?3)",
    )
    .bind(RoutingState::NeedsHuman.as_str())
    .bind(room.as_str())
    .bind(seq)
    .bind(RoutingState::NeedsRouting.as_str())
    .execute(&mut **tx)
    .await?;
    if result.rows_affected() == 0 {
        return Ok(None);
    }
    let event = insert_room_event(tx, room, &RoomEventKind::RoutingEscalated { seq }, at).await?;
    Ok(Some(event))
}

/// The facts of a finish for [`finish_rows`].
struct FinishFacts<'a> {
    /// The member is removed.
    removed: bool,
    /// The member runs a session that was replaced (section 10.2).
    replaced: bool,
    /// The gate switch.
    gate: bool,
    outcome: InputOutcome,
    turn: Option<&'a TurnId>,
    /// The time of a room event `RoutingEscalated`.
    now: UnixMillis,
}

/// One open delivery of a finish, with the facts of its message.
type OpenRow = (
    i64,
    String,
    Seq,
    bool,
    bool,
    i64,
    Option<String>,
    Option<String>,
    String,
    bool,
);

/// The new values of one delivery of a finish.
struct NextRow {
    state: DeliveryState,
    attempts: i64,
    reflagged: bool,
    input_id: Option<String>,
    turn_id: Option<String>,
    /// The message goes to `needs_human` ([`escalate_message`]).
    escalate: bool,
}

/// M5: the body of [`HubWriter::finish_inputs`] with the gate switch on, or
/// for a session that was replaced (`docs/design-m5.md`, sections 4.3 and
/// 10.2). It gives each `in_turn` delivery of the member with these inputs
/// its new values ([`next_row`]), and sends each message whose gate
/// delivery ends with no decision to `needs_human`, in the transaction of
/// the caller. Returns the changed deliveries and the written room events
/// `RoutingEscalated`.
async fn finish_rows(
    tx: &mut Transaction<'static, Sqlite>,
    member: &MemberId,
    inputs: &str,
    facts: &FinishFacts<'_>,
    converted: &mut Vec<(RoomId, Seq)>,
) -> StoreResult<(Vec<Delivery>, Vec<RoomEvent>)> {
    let open: Vec<OpenRow> = sqlx::query_as(
        "SELECT d.rowid, d.room_id, d.seq, d.needs_routing, d.reflagged, d.attempts, \
           d.input_id, d.turn_id, m.routing_state, \
           EXISTS (SELECT 1 FROM routing_decisions rd \
             WHERE rd.room_id = d.room_id AND rd.seq = d.seq) \
         FROM deliveries d JOIN messages m ON m.room_id = d.room_id AND m.seq = d.seq \
         WHERE d.recipient = ?1 AND d.state = ?2 \
           AND d.input_id IN (SELECT value FROM json_each(?3)) \
         ORDER BY d.room_id, d.seq",
    )
    .bind(member.as_str())
    .bind(DeliveryState::InTurn.as_str())
    .bind(inputs)
    .fetch_all(&mut **tx)
    .await?;
    let mut changed = Vec::with_capacity(open.len());
    let mut escalations = Vec::new();
    for row in open {
        let (rowid, room, seq) = (row.0, RoomId(row.1.clone()), row.2);
        let next = next_row(&row, facts)?;
        let delivery = sqlx::query(concat!(
            "UPDATE deliveries SET state = ?, attempts = ?, reflagged = ?, input_id = ?, \
               turn_id = ? WHERE rowid = ?",
            returning_delivery!()
        ))
        .bind(next.state.as_str())
        .bind(next.attempts)
        .bind(next.reflagged)
        .bind(next.input_id.as_deref())
        .bind(next.turn_id.as_deref())
        .bind(rowid)
        .fetch_one(&mut **tx)
        .await?;
        changed.push(rows::delivery_from_row(&delivery)?);
        if next.escalate
            && let Some(event) = escalate_message(tx, &room, seq, facts.now, converted).await?
        {
            escalations.push(event);
        }
    }
    Ok((changed, escalations))
}

/// The new values of one open delivery of a finish: the table of
/// `docs/design-m5.md`, section 4.3, and the M1 and M2 rules for a plain
/// row.
fn next_row(row: &OpenRow, facts: &FinishFacts<'_>) -> StoreResult<NextRow> {
    let (_, _, _, needs_routing, reflagged, attempts, input_id, turn_id, state, decided) = row;
    let message_state: RoutingState = state
        .parse()
        .map_err(|error| StoreError::Corrupt(format!("messages.routing_state: {error}")))?;
    let undecided = *needs_routing
        && !*decided
        && matches!(
            message_state,
            RoutingState::NeedsRouting | RoutingState::NeedsHuman
        );
    let turn = facts.turn.map(|turn| turn.as_str().to_owned());
    let retry = matches!(facts.outcome, InputOutcome::Retry { .. });
    let keep = NextRow {
        state: DeliveryState::Pending,
        attempts: *attempts,
        reflagged: *reflagged,
        input_id: None,
        turn_id: turn_id.clone(),
        escalate: false,
    };
    let done = NextRow {
        state: DeliveryState::Done,
        input_id: input_id.clone(),
        turn_id: turn.clone(),
        ..keep
    };
    let max = i64::from(MAX_DELIVERY_ATTEMPTS);
    let next = if *needs_routing && *decided {
        // The M2 rule `decided_routing_row!`: `done`, with no attempt.
        if retry {
            NextRow {
                state: DeliveryState::Done,
                ..keep
            }
        } else {
            done
        }
    } else if undecided && facts.replaced {
        // Section 10.2: the new session gets the message as a new one.
        NextRow {
            reflagged: false,
            attempts: 0,
            turn_id: None,
            ..keep
        }
    } else if undecided && facts.gate {
        match facts.outcome {
            _ if facts.removed && retry => NextRow {
                state: DeliveryState::Failed,
                escalate: true,
                ..keep
            },
            // The first turn with no decision: the re-flag.
            InputOutcome::Done if !*reflagged && !facts.removed => NextRow {
                reflagged: true,
                turn_id: None,
                ..keep
            },
            // The second turn with no decision: the human.
            InputOutcome::Done => NextRow {
                escalate: true,
                ..done
            },
            InputOutcome::Retry {
                count_attempt: true,
            } => {
                let attempts = attempts.saturating_add(1);
                let failed = attempts >= max;
                NextRow {
                    state: if failed {
                        DeliveryState::Failed
                    } else {
                        DeliveryState::Pending
                    },
                    attempts,
                    escalate: failed,
                    ..keep
                }
            }
            InputOutcome::Retry {
                count_attempt: false,
            } => keep,
        }
    } else {
        // A plain row: the M1 rules, and the M2 rule of a removed member.
        match facts.outcome {
            _ if facts.removed && retry => NextRow {
                state: DeliveryState::Failed,
                ..keep
            },
            InputOutcome::Done => done,
            InputOutcome::Retry {
                count_attempt: true,
            } => {
                let attempts = attempts.saturating_add(1);
                NextRow {
                    state: if attempts >= max {
                        DeliveryState::Failed
                    } else {
                        DeliveryState::Pending
                    },
                    attempts,
                    ..keep
                }
            }
            InputOutcome::Retry {
                count_attempt: false,
            } => keep,
        }
    };
    Ok(next)
}

/// The routing state of a message. [`StoreError::NotFound`] when the room
/// has no such message.
async fn message_state(
    tx: &mut Transaction<'static, Sqlite>,
    room: &RoomId,
    seq: Seq,
) -> StoreResult<RoutingState> {
    let state: Option<String> =
        sqlx::query_scalar("SELECT routing_state FROM messages WHERE room_id = ? AND seq = ?")
            .bind(room.as_str())
            .bind(seq)
            .fetch_optional(&mut **tx)
            .await?;
    state
        .ok_or_else(|| StoreError::NotFound(format!("message {seq} of room {room}")))?
        .parse()
        .map_err(|error| StoreError::Corrupt(format!("messages.routing_state: {error}")))
}

/// One message, read in the transaction of the caller.
async fn read_message(
    tx: &mut Transaction<'static, Sqlite>,
    room: &RoomId,
    seq: Seq,
) -> StoreResult<Message> {
    let row = sqlx::query(concat!(
        "SELECT ",
        message_columns!(),
        " FROM messages m WHERE m.room_id = ? AND m.seq = ?"
    ))
    .bind(room.as_str())
    .bind(seq)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| StoreError::NotFound(format!("message {seq} of room {room}")))?;
    rows::message_from_row(&row)
}

/// Writes the decision row and the new routing state of its message. The
/// message must be undecided (`needs_routing` or `needs_human`), and the
/// decider a member of the room.
async fn write_decision(
    tx: &mut Transaction<'static, Sqlite>,
    decision: &RoutingDecision,
    new_state: RoutingState,
) -> StoreResult<()> {
    ensure_undecided(tx, &decision.room_id, decision.seq).await?;
    insert_decision(tx, decision, new_state).await
}

/// [`StoreError::Conflict`] when the message has a decision row, or is not
/// undecided (`needs_routing` or `needs_human`). [`StoreError::NotFound`]
/// when the room has no such message.
async fn ensure_undecided(
    tx: &mut Transaction<'static, Sqlite>,
    room: &RoomId,
    seq: Seq,
) -> StoreResult<()> {
    let state = message_state(tx, room, seq).await?;
    let decided_by: Option<String> = sqlx::query_scalar(
        "SELECT decided_by FROM routing_decisions WHERE room_id = ? AND seq = ?",
    )
    .bind(room.as_str())
    .bind(seq)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some(by) = decided_by {
        return Err(StoreError::Conflict(format!(
            "message {seq} of room {room} is already decided by {by}"
        )));
    }
    if !matches!(state, RoutingState::NeedsRouting | RoutingState::NeedsHuman) {
        return Err(StoreError::Conflict(format!(
            "message {seq} of room {room} is {state}, not undecided"
        )));
    }
    Ok(())
}

/// Inserts the decision row (with its `notice_seq`) and writes the new
/// routing state of its message. The decider must be an active member of
/// the room. The caller checked the state of the message.
async fn insert_decision(
    tx: &mut Transaction<'static, Sqlite>,
    decision: &RoutingDecision,
    new_state: RoutingState,
) -> StoreResult<()> {
    let (room, seq) = (&decision.room_id, decision.seq);
    ensure_active_member(tx, &decision.decided_by, room).await?;
    sqlx::query(
        "INSERT INTO routing_decisions (room_id, seq, decided_by, action, to_json, note, \
           decided_at, notice_seq) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(room.as_str())
    .bind(seq)
    .bind(decision.decided_by.as_str())
    .bind(decision.action.as_str())
    .bind(rows::to_json(&decision.to, "to_json")?)
    .bind(decision.note.as_deref())
    .bind(decision.decided_at)
    .bind(decision.notice_seq)
    .execute(&mut **tx)
    .await
    .map_err(|error| {
        rows::write_error(
            error,
            || format!("message {seq} of room {room} is already decided"),
            || format!("the decision of message {seq} of room {room} refers to a missing row"),
        )
    })?;
    sqlx::query("UPDATE messages SET routing_state = ? WHERE room_id = ? AND seq = ?")
        .bind(new_state.as_str())
        .bind(room.as_str())
        .bind(seq)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

/// M5: the deliveries of a gate decision (`docs/design-m5.md`, section 5.3,
/// step 3): a new `pending` row for each recipient, plain for `allow` and
/// with `routed_by` and `route_note` for `redirect`. A recipient with a row
/// of the message already (the moderator, with its gate delivery) gets no
/// second row: its row becomes the new row in each state, with no attempt,
/// no input and no turn, by the M2 rule "A route to the moderator"
/// (`docs/design-m2.md`, section 5.4). A running turn that holds it thus
/// does not finish it, and the next claim gives it. Each recipient must be
/// an active member of the room.
async fn gate_deliveries(
    tx: &mut Transaction<'static, Sqlite>,
    room: &RoomId,
    seq: Seq,
    deliveries: &[NewDelivery],
) -> StoreResult<()> {
    for delivery in deliveries {
        let recipient = &delivery.recipient;
        ensure_active_member(tx, recipient, room).await?;
        sqlx::query(
            "INSERT INTO deliveries (room_id, seq, recipient, state, needs_routing, routed_by, \
               route_note) VALUES (?1, ?2, ?3, ?4, 0, ?5, ?6) \
             ON CONFLICT (room_id, seq, recipient) DO UPDATE SET \
               state = excluded.state, needs_routing = 0, reflagged = 0, attempts = 0, \
               input_id = NULL, turn_id = NULL, \
               routed_by = excluded.routed_by, route_note = excluded.route_note",
        )
        .bind(room.as_str())
        .bind(seq)
        .bind(recipient.as_str())
        .bind(DeliveryState::Pending.as_str())
        .bind(delivery.routed_by.as_ref().map(MemberId::as_str))
        .bind(delivery.route_note.as_deref())
        .execute(&mut **tx)
        .await
        .map_err(|error| {
            rows::write_error(
                error,
                || {
                    format!(
                        "message {seq} of room {room}: the delivery to {recipient} is not unique"
                    )
                },
                || format!("message {seq} of room {room}: recipient {recipient} does not exist"),
            )
        })?;
    }
    Ok(())
}

/// M5 (`docs/design-m5.md`, sections 12.3 and 13.4): the fields that
/// `set_moderator` writes to each moderator row, from the room after its
/// change (`room.roster_rev` is the new revision).
fn moderator_fields(room: &Room, moderator: &Member, prompt_rev: u32) -> Member {
    Member {
        permission_preset: Some(crate::model::PermissionPreset::Ask),
        cwd: None,
        adopt_session: None,
        joined_seq: room.next_seq,
        roster_at: room.roster_rev,
        seen: ContextRevs {
            roster: room.roster_rev,
            brief: room.brief_rev,
            prompt: prompt_rev,
        },
        prompt_rev,
        ..moderator.clone()
    }
}

/// The add of [`HubWriter::set_moderator`]: a new moderator row, in the
/// transaction of the caller. `Conflict` when the name is taken in the room
/// (also by a removed member), or when the room has an active moderator.
async fn add_moderator_row(
    tx: &mut Transaction<'static, Sqlite>,
    room: &Room,
    moderator: &Member,
) -> StoreResult<Member> {
    let taken: Option<i64> =
        sqlx::query_scalar("SELECT 1 FROM members WHERE room_id = ? AND name = ?")
            .bind(room.id.as_str())
            .bind(&moderator.name)
            .fetch_optional(&mut **tx)
            .await?;
    if taken.is_some() {
        return Err(StoreError::Conflict(format!(
            "room {} has a member with the name {:?}",
            room.id, moderator.name
        )));
    }
    let current: Option<String> = sqlx::query_scalar(
        "SELECT name FROM members WHERE room_id = ? AND is_moderator = 1 AND removed_at IS NULL",
    )
    .bind(room.id.as_str())
    .fetch_optional(&mut **tx)
    .await?;
    if let Some(current) = current {
        return Err(StoreError::Conflict(format!(
            "room {} has the moderator {current:?}",
            room.id
        )));
    }
    let row = Member {
        replace_count: 0,
        removed_at: None,
        ..moderator_fields(room, moderator, moderator.prompt_rev)
    };
    insert_member(tx, &row).await?;
    Ok(row)
}

/// The replace of [`HubWriter::set_moderator`]: the new settings of the
/// stored moderator row, in the transaction of the caller. `NotFound` for
/// an unknown ID, `Conflict` for a row that is removed, of another room or
/// not the moderator.
async fn replace_moderator_row(
    tx: &mut Transaction<'static, Sqlite>,
    room: &Room,
    moderator: &Member,
) -> StoreResult<Member> {
    let row = sqlx::query(concat!(
        "SELECT ",
        member_columns!(),
        " FROM members WHERE id = ?"
    ))
    .bind(moderator.id.as_str())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| StoreError::NotFound(format!("member {}", moderator.id)))?;
    let old = rows::member_from_row(&row)?;
    if old.room_id != room.id || old.removed_at.is_some() || !old.is_moderator {
        return Err(StoreError::Conflict(format!(
            "member {} is not the active moderator of room {}",
            old.id, room.id
        )));
    }
    let new = moderator_fields(room, moderator, old.prompt_rev.saturating_add(1));
    let row = sqlx::query(concat!(
        "UPDATE members SET provider = ?, model = ?, effort = ?, prompt = ?, \
           context_policy = ?, compact_threshold = ?, permission_preset = ?, cwd = NULL, \
           adopt_session = NULL, joined_seq = ?, catch_up_json = ?, seen_json = ?, \
           prompt_rev = ?, roster_at = ?, replace_count = replace_count + 1 \
         WHERE id = ? RETURNING ",
        member_columns!()
    ))
    .bind(new.provider.as_ref().map(|provider| provider.as_str()))
    .bind(new.model.as_deref())
    .bind(new.effort.map(|effort| effort.as_str()))
    .bind(&new.prompt)
    .bind(new.context_policy.as_str())
    .bind(f64::from(new.compact_threshold))
    .bind(new.permission_preset.map(|preset| preset.as_str()))
    .bind(new.joined_seq)
    .bind(rows::to_json(&new.catch_up, "catch_up_json")?)
    .bind(rows::to_json(&new.seen, "seen_json")?)
    .bind(new.prompt_rev)
    .bind(new.roster_at)
    .bind(old.id.as_str())
    .fetch_one(&mut **tx)
    .await?;
    rows::member_from_row(&row)
}

/// The undecided messages of a sender that is not an agent in one room
/// (`docs/design-m5.md`, section 13.8; ?1 is the room). The states and the
/// kind are literals, not parameters: SQLite uses the partial index
/// `messages_undecided` only when the query text holds its condition, as
/// `NEEDS_HUMAN_COUNT` of `read.rs`. The claim of each moderator runs it,
/// so with nothing to convert it reads only the undecided messages of the
/// room. A test checks the plan.
const UNDECIDED_OF_HUMAN: &str = "SELECT m.seq FROM messages m \
     JOIN members s ON s.id = m.from_member \
     WHERE m.room_id = ?1 AND m.routing_state IN ('needs_routing', 'needs_human') \
       AND s.kind <> 'agent' \
       AND NOT EXISTS (SELECT 1 FROM routing_decisions rd \
         WHERE rd.room_id = m.room_id AND rd.seq = m.seq) \
     ORDER BY m.seq";

/// The undecided messages of an agent in one room, for the gate deliveries
/// of [`HubWriter::set_moderator`] (?1 is the room). On the index
/// `messages_undecided`, as [`UNDECIDED_OF_HUMAN`].
const UNDECIDED_OF_AGENTS: &str = "SELECT m.seq FROM messages m \
     JOIN members s ON s.id = m.from_member \
     WHERE m.room_id = ?1 AND m.routing_state IN ('needs_routing', 'needs_human') \
       AND s.kind = 'agent' \
       AND NOT EXISTS (SELECT 1 FROM routing_decisions rd \
         WHERE rd.room_id = m.room_id AND rd.seq = m.seq) \
     ORDER BY m.seq";

/// The step of [`HubWriter::convert_human_waiting`] (`docs/design-m5.md`,
/// section 13.8), in the transaction of the caller. Returns the seq of each
/// changed message, in order.
async fn convert_human_rows(
    tx: &mut Transaction<'static, Sqlite>,
    room: &RoomId,
) -> StoreResult<Vec<Seq>> {
    let seqs: Vec<Seq> = sqlx::query_scalar(UNDECIDED_OF_HUMAN)
        .bind(room.as_str())
        .fetch_all(&mut **tx)
        .await?;
    for seq in &seqs {
        convert_message(tx, room, *seq).await?;
    }
    Ok(seqs)
}

/// Section 13.8 for one message, in the transaction of the caller: an
/// undecided message with no decision goes to `addressed` when it has a
/// delivery, else to `stored_only`, and its deliveries lose the mark of a
/// gate delivery and keep their state. The caller knows that the sender is
/// not an agent. Returns false when the message was not undecided: then
/// nothing changes.
async fn convert_message(
    tx: &mut Transaction<'static, Sqlite>,
    room: &RoomId,
    seq: Seq,
) -> StoreResult<bool> {
    let result = sqlx::query(
        "UPDATE messages SET routing_state = CASE WHEN EXISTS (SELECT 1 FROM deliveries d \
           WHERE d.room_id = messages.room_id AND d.seq = messages.seq) THEN ?1 ELSE ?2 END \
         WHERE room_id = ?3 AND seq = ?4 AND routing_state IN (?5, ?6) \
           AND NOT EXISTS (SELECT 1 FROM routing_decisions rd \
             WHERE rd.room_id = ?3 AND rd.seq = ?4)",
    )
    .bind(RoutingState::Addressed.as_str())
    .bind(RoutingState::StoredOnly.as_str())
    .bind(room.as_str())
    .bind(seq)
    .bind(RoutingState::NeedsRouting.as_str())
    .bind(RoutingState::NeedsHuman.as_str())
    .execute(&mut **tx)
    .await?;
    if result.rows_affected() == 0 {
        return Ok(false);
    }
    sqlx::query(
        "UPDATE deliveries SET needs_routing = 0, reflagged = 0 \
         WHERE room_id = ? AND seq = ? AND (needs_routing = 1 OR reflagged = 1)",
    )
    .bind(room.as_str())
    .bind(seq)
    .execute(&mut **tx)
    .await?;
    Ok(true)
}

/// The M5 writes (`docs/design-m5.md`, section 8.2). Issue 2.1 wrote
/// `decide_gate`, `continue_allowed` and `escalate`. Issue 3.1 wrote
/// `set_moderator` and `convert_human_waiting`.
impl HubWriter {
    /// One transaction: the decision row (with `notice_seq`), the decision
    /// notice with its delivery, the deliveries of the decided message, the
    /// new state, and `done` for each pending gate delivery of the message
    /// (`docs/design-m5.md`, section 5.3). The writes come in the order of
    /// section 5.3. The decision notice gets the next `seq` of the room, and
    /// one `pending` delivery for each member of its `to` that is an active
    /// agent: none for a removed sender (section 5.4). A failure writes
    /// nothing. Returns the decided message with its new state and the
    /// decision notice.
    ///
    /// The shape of the call: `allow` sets `routed` and has no decision
    /// notice and only plain deliveries; `redirect` sets `routed`, has a
    /// decision notice, and each delivery has `routed_by` = the decider;
    /// `refuse` sets `dismissed`, has a decision notice and no delivery. The
    /// decision notice has the kind `decision`, `from` = the decider and
    /// `reply_to` = the decided message. `decision.notice_seq` is not read:
    /// the store sets it.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Conflict`] when the message has a decision or
    /// does not wait (`needs_routing` or `needs_human`), when the call does
    /// not have the shape above, when the decision notice names a member
    /// that is not an agent (the human: PRD 7.2), when a recipient occurs two
    /// times, or when the decider or a recipient is removed. Returns
    /// [`StoreError::NotFound`] when the message, the decider or a
    /// recipient does not exist in the room.
    pub async fn decide_gate(
        &mut self,
        decision: &RoutingDecision,
        deliveries: &[NewDelivery],
        notice: Option<&NewMessage>,
        new_state: RoutingState,
    ) -> StoreResult<Decided> {
        check_gate_decision(decision, deliveries, notice, new_state)?;
        let recipients: Vec<MemberId> = deliveries
            .iter()
            .map(|delivery| delivery.recipient.clone())
            .collect();
        ensure_distinct(&recipients)?;
        let (room, seq) = (&decision.room_id, decision.seq);
        let now = self.clock.now();
        let mut tx = rows::begin_write(&self.writer).await?;
        ensure_undecided(&mut tx, room, seq).await?;
        // 1. The decision row, with the `seq` that the decision notice gets.
        let notice_seq = match notice {
            Some(_) => {
                let next: Option<Seq> =
                    sqlx::query_scalar("SELECT next_seq FROM rooms WHERE id = ?")
                        .bind(room.as_str())
                        .fetch_optional(&mut *tx)
                        .await?;
                Some(next.ok_or_else(|| StoreError::NotFound(format!("room {room}")))?)
            }
            None => None,
        };
        let row = RoutingDecision {
            notice_seq,
            ..decision.clone()
        };
        insert_decision(&mut tx, &row, new_state).await?;
        // 2. The decision notice and its delivery to the sender. A decision
        // notice goes only to an agent: a message of the human is never a
        // gate item (PRD 7.2).
        let notice = match notice {
            Some(draft) => {
                for member in &draft.to {
                    ensure_agent(&mut tx, member, room).await?;
                }
                let mut to = Vec::new();
                for member in &draft.to {
                    if is_active_agent(&mut tx, member, room).await? {
                        to.push(member.clone());
                    }
                }
                let written = insert_message(&mut tx, draft, &to, now).await?;
                if Some(written.seq) != notice_seq {
                    return Err(StoreError::Corrupt(format!(
                        "the decision notice of message {seq} of room {room} has seq {}, not {notice_seq:?}",
                        written.seq
                    )));
                }
                Some(written)
            }
            None => None,
        };
        // 3. The deliveries of the decided message. (4. The state: in
        // `insert_decision`.)
        gate_deliveries(&mut tx, room, seq, deliveries).await?;
        // 5. Each `pending` gate delivery of the message goes to `done` with
        // no turn. An `in_turn` one goes to `done` at its finish
        // (`decided_routing_row!`).
        sqlx::query(
            "UPDATE deliveries SET state = ? \
             WHERE room_id = ? AND seq = ? AND needs_routing = 1 AND state = ?",
        )
        .bind(DeliveryState::Done.as_str())
        .bind(room.as_str())
        .bind(seq)
        .bind(DeliveryState::Pending.as_str())
        .execute(&mut *tx)
        .await?;
        let message = read_message(&mut tx, room, seq).await?;
        tx.commit().await?;
        Ok(Decided { message, notice })
    }

    /// M5: Continue of a `capped` message as the gate decision `allow` of
    /// the human (`docs/design-m5.md`, section 16, "Continue"). One
    /// transaction: depth 0 and the state `routed` of the message, the
    /// decision row, one plain `pending` delivery for each recipient, and the
    /// room event `Continued` at `decided_at`. Returns the message and the
    /// room event. A failure writes nothing.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Conflict`] when the message is not `capped`,
    /// when it has a decision, when the action is not `allow`, when a
    /// delivery is not plain, when there is no delivery, when a recipient
    /// occurs two times, or when the decider or a recipient is removed.
    /// Returns [`StoreError::NotFound`] when the message, the decider or a
    /// recipient does not exist in the room.
    pub async fn continue_allowed(
        &mut self,
        decision: &RoutingDecision,
        deliveries: &[NewDelivery],
    ) -> StoreResult<(Message, RoomEvent)> {
        if decision.action != DecisionAction::Allow
            || deliveries.is_empty()
            || deliveries
                .iter()
                .any(|delivery| delivery.routed_by.is_some())
        {
            return Err(StoreError::Conflict(format!(
                "a Continue is one decision allow with plain deliveries, not {} with {} deliveries",
                decision.action,
                deliveries.len()
            )));
        }
        let recipients: Vec<MemberId> = deliveries
            .iter()
            .map(|delivery| delivery.recipient.clone())
            .collect();
        ensure_distinct(&recipients)?;
        let (room, seq) = (&decision.room_id, decision.seq);
        let mut tx = rows::begin_write(&self.writer).await?;
        let current = message_state(&mut tx, room, seq).await?;
        if current != RoutingState::Capped {
            return Err(StoreError::Conflict(format!(
                "message {seq} of room {room} is {current}, not capped"
            )));
        }
        sqlx::query("UPDATE messages SET depth = 0 WHERE room_id = ? AND seq = ?")
            .bind(room.as_str())
            .bind(seq)
            .execute(&mut *tx)
            .await?;
        let row = RoutingDecision {
            notice_seq: None,
            ..decision.clone()
        };
        insert_decision(&mut tx, &row, RoutingState::Routed).await?;
        gate_deliveries(&mut tx, room, seq, deliveries).await?;
        let message = read_message(&mut tx, room, seq).await?;
        let event = insert_room_event(
            &mut tx,
            room,
            &RoomEventKind::Continued { seq },
            decision.decided_at,
        )
        .await?;
        tx.commit().await?;
        Ok((message, event))
    }

    /// A new moderator row (a room with none), or the new settings of the
    /// moderator row (a replace, with `replace_count + 1`): section 13.4. In
    /// the same transaction, for each undecided message of the room: the
    /// state `needs_routing`, and the gate delivery to the moderator by this
    /// rule: no row: a new `pending` row. A `pending`, `done` or `failed`
    /// row: `pending`, `reflagged = 0`, attempts 0. An `in_turn` row: no
    /// change (it returns through the finish of the old turn, section 4.3).
    /// `event`: `ModeratorSet` or `EarlierModeratorReplaced`, written in the
    /// same transaction. Returns the member, the room, the seq of each
    /// undecided message and the written room event.
    ///
    /// As built (issue 3.1):
    ///
    /// - The room gets `roster_rev + 1`, and the member `roster_at` = the new
    ///   revision, `joined_seq` = the next `seq`, and `seen` = the revisions
    ///   of the room after the change, with its own `prompt_rev`.
    /// - The row has `permission_preset = ask`, no `cwd` and no
    ///   `adopt_session`, whatever `moderator` holds (section 13.2).
    /// - An add (`replaced: false`) inserts `moderator` with `replace_count`
    ///   0. A replace (`replaced: true`) changes the stored row with the ID
    ///   of `moderator`: the provider, the model, the effort, the prompt,
    ///   the context policy, the threshold and the catch-up of `moderator`,
    ///   `prompt_rev + 1` and `replace_count + 1`. The name, the role,
    ///   `worktree_path` and `branch` stay.
    /// - The undecided messages are the messages of an agent with no
    ///   decision, in `needs_routing` or `needs_human`. A message of the human
    ///   is never a gate item (PRD 7.2; section 13.8 converts each one of an
    ///   earlier version), so this method never gives one a gate delivery.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] when the room or (a replace) the
    /// member does not exist. Returns [`StoreError::Conflict`] when the room
    /// is closed, when `moderator` is not a moderator of this room, at an
    /// add when the name is taken in the room (also by a removed member) or
    /// the room has an active moderator, and at a replace when the stored row
    /// is removed, of another room or not the moderator. Then nothing
    /// changes.
    pub async fn set_moderator(
        &mut self,
        room: &RoomId,
        moderator: &Member,
        replaced: bool,
        event: &RoomEventKind,
    ) -> StoreResult<(Member, Room, Vec<Seq>, RoomEvent)> {
        if moderator.room_id != *room
            || !moderator.is_moderator
            || moderator.kind != MemberKind::Agent
        {
            return Err(StoreError::Conflict(format!(
                "member {:?} ({}) is not a moderator of room {room}",
                moderator.name, moderator.id
            )));
        }
        let now = self.clock.now();
        let mut tx = rows::begin_write(&self.writer).await?;
        // 1. The room: the roster changes.
        let row = sqlx::query(concat!(
            "UPDATE rooms SET roster_rev = roster_rev + 1 WHERE id = ? RETURNING ",
            room_columns!()
        ))
        .bind(room.as_str())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| StoreError::NotFound(format!("room {room}")))?;
        let updated = rows::room_from_row(&row)?;
        if updated.state == RoomState::Closed {
            return Err(StoreError::Conflict(format!("room {room} is closed")));
        }
        // 2. The member row.
        let member = if replaced {
            replace_moderator_row(&mut tx, &updated, moderator).await?
        } else {
            add_moderator_row(&mut tx, &updated, moderator).await?
        };
        // 3. Each undecided message of an agent goes to the moderator.
        let seqs: Vec<Seq> = sqlx::query_scalar(UNDECIDED_OF_AGENTS)
            .bind(room.as_str())
            .fetch_all(&mut *tx)
            .await?;
        for seq in &seqs {
            sqlx::query(
                "UPDATE messages SET routing_state = ?1 \
                 WHERE room_id = ?2 AND seq = ?3 AND routing_state <> ?1",
            )
            .bind(RoutingState::NeedsRouting.as_str())
            .bind(room.as_str())
            .bind(seq)
            .execute(&mut *tx)
            .await?;
            // No row: a new `pending` gate delivery. A `pending`, `done` or
            // `failed` row: `pending` as new. An `in_turn` row does not
            // change: it returns through the finish of the old turn
            // (sections 4.3 and 10.2).
            sqlx::query(
                "INSERT INTO deliveries (room_id, seq, recipient, state, needs_routing) \
                 VALUES (?1, ?2, ?3, ?4, 1) \
                 ON CONFLICT (room_id, seq, recipient) DO UPDATE SET \
                   state = excluded.state, needs_routing = 1, reflagged = 0, attempts = 0, \
                   input_id = NULL, turn_id = NULL \
                 WHERE deliveries.state <> ?5",
            )
            .bind(room.as_str())
            .bind(seq)
            .bind(member.id.as_str())
            .bind(DeliveryState::Pending.as_str())
            .bind(DeliveryState::InTurn.as_str())
            .execute(&mut *tx)
            .await?;
        }
        // 4. The room event: the time limit of each waiting message starts
        // at it (section 5.5).
        let written = insert_room_event(&mut tx, room, event, now).await?;
        tx.commit().await?;
        Ok((member, updated, seqs, written))
    }

    /// M5 (`docs/design-m5.md`, section 13.8): each undecided message of the
    /// human in the room becomes a normal message, in one transaction. Its
    /// deliveries lose the mark of a gate delivery (`needs_routing = 0`,
    /// `reflagged = 0`) and keep their state. The message goes to
    /// `addressed` when it has a delivery, else to `stored_only`. No new
    /// delivery. Returns the seq of each changed message, in order. A second
    /// call finds nothing.
    ///
    /// Issue 3.1 adds this method to the contract of section 8.2. The hub
    /// calls it in `members::upgrade_room` and before `set_moderator`. The
    /// claim of the moderator with the gate switch on does the same step in
    /// its own transaction first ([`Self::claim_deliveries`]), so that a
    /// failed upgrade never gives the moderator a message of the human as a
    /// gate item.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn convert_human_waiting(&mut self, room: &RoomId) -> StoreResult<Vec<Seq>> {
        let mut tx = rows::begin_write(&self.writer).await?;
        let seqs = convert_human_rows(&mut tx, room).await?;
        tx.commit().await?;
        Ok(seqs)
    }

    /// Adds one counted delivery turn of the moderator to
    /// `rooms.moderator_turns` (`docs/design-m5.md`, sections 6.3 and 8.2).
    /// The turn also counts in `turns_used`: the caller adds it there with
    /// [`Self::add_turn_used`]. Returns the new count.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] when the room does not exist.
    pub async fn add_moderator_turn(&mut self, room: &RoomId) -> StoreResult<u32> {
        let count: Option<i64> = sqlx::query_scalar(
            "UPDATE rooms SET moderator_turns = moderator_turns + 1 WHERE id = ? \
             RETURNING moderator_turns",
        )
        .bind(room.as_str())
        .fetch_optional(&self.writer)
        .await?;
        let count = count.ok_or_else(|| StoreError::NotFound(format!("room {room}")))?;
        Ok(u32::try_from(count).unwrap_or(u32::MAX))
    }

    /// One transaction: each given message that is `needs_routing` and has
    /// no decision goes to `needs_human`, with one `RoutingEscalated` room
    /// event. Returns the written room events, one for each message that it
    /// changed (the time limit, section 5.5). The gate delivery of the message does not change:
    /// the moderator can still decide it. A message in another state, or
    /// with a decision, does not change. A failure writes nothing.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn escalate(&mut self, room: &RoomId, seqs: &[Seq]) -> StoreResult<Vec<RoomEvent>> {
        self.converted.clear();
        let now = self.clock.now();
        let mut tx = rows::begin_write(&self.writer).await?;
        let mut changed = Vec::new();
        let mut converted = Vec::new();
        for seq in seqs {
            if let Some(event) = escalate_message(&mut tx, room, *seq, now, &mut converted).await? {
                changed.push(event);
            }
        }
        tx.commit().await?;
        self.converted = converted;
        Ok(changed)
    }
}

/// What [`HubWriter::delete_room`] deleted (`docs/design-m4.md`, section
/// 8.3): the worktree paths of the members for the confirmation text, and
/// the member IDs for the scratch folders.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeletedRoom {
    pub worktrees: Vec<String>,
    pub members: Vec<MemberId>,
}

/// The M4 writes (`docs/design-m4.md`, sections 4.2 and 8.3).
impl HubWriter {
    /// Like [`Self::claim_deliveries`] (design 3.3, PRD 7.4 size limit), but
    /// only the `pending` deliveries of the member whose message has
    /// `urgent = 1`, in `seq` order. A paused or closed room, or a removed
    /// member, gives an empty list. The turn limits are not checked: a steer
    /// starts no turn. The size limit counts only the urgent deliveries.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] when the member does not exist.
    pub async fn claim_urgent_deliveries(
        &mut self,
        member: &MemberId,
        input: &InputId,
    ) -> StoreResult<Vec<(Delivery, Message)>> {
        self.claim_pending(member, input, true).await
    }

    /// Deletes each row of a `closed` room in one transaction (section
    /// 8.3). `Conflict` for a room that is not closed. Returns the
    /// worktree paths and the member IDs, for the confirmation text and the
    /// scratch folders. It is the one `DELETE` of supervisor tables outside
    /// the supervisor writer (`tests/architecture.rs`): keep each such
    /// statement in the body of this function.
    ///
    /// The rows, children before parents (the foreign keys are on): the
    /// turn events, the turns, the approvals (also the "Always allow" rules
    /// of the members), the sessions, the deliveries, the routing decisions,
    /// the room events, the messages, the `child_processes` rows of the
    /// members that have an end time, the members (also the removed ones),
    /// and the room. A `child_processes` row with no end time stays for the
    /// startup sweep (section 8.3). One transaction: a crash or an error
    /// leaves each row of the room.
    ///
    /// The write connection has `secure_delete = ON`, so the deleted
    /// content is overwritten with zeros. After the commit, a WAL checkpoint
    /// (`TRUNCATE`) moves the overwritten pages into the database file and
    /// empties the WAL file, so that the old page copies go too. The
    /// checkpoint is best effort: a failure or an incomplete checkpoint (an
    /// open read) is logged and does not fail the delete.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] for an unknown room, [`StoreError::Conflict`]
    /// for a room that is not `closed`, else a [`StoreError`].
    pub async fn delete_room(&mut self, room: &RoomId) -> StoreResult<DeletedRoom> {
        let mut tx = rows::begin_write(&self.writer).await?;
        let state: Option<String> = sqlx::query_scalar("SELECT state FROM rooms WHERE id = ?")
            .bind(room.as_str())
            .fetch_optional(&mut *tx)
            .await?;
        let state: RoomState = state
            .ok_or_else(|| StoreError::NotFound(format!("room {room}")))?
            .parse()
            .map_err(|error| StoreError::Corrupt(format!("rooms.state: {error}")))?;
        if state != RoomState::Closed {
            return Err(StoreError::Conflict(format!(
                "room {room} is {}; only a closed room can be deleted",
                state.as_str()
            )));
        }
        let members: Vec<(String, Option<String>)> = sqlx::query_as(
            "SELECT id, worktree_path FROM members WHERE room_id = ? ORDER BY rowid",
        )
        .bind(room.as_str())
        .fetch_all(&mut *tx)
        .await?;

        // The members of the room (also the removed ones) give the rows of
        // the tables that have no room ID.
        let statements: [&'static str; 11] = [
            "DELETE FROM turn_events WHERE turn_id IN (SELECT id FROM turns WHERE member_id IN \
             (SELECT id FROM members WHERE room_id = ?1))",
            "DELETE FROM turns WHERE member_id IN (SELECT id FROM members WHERE room_id = ?1)",
            "DELETE FROM approvals WHERE room_id = ?1 \
             OR member_id IN (SELECT id FROM members WHERE room_id = ?1)",
            "DELETE FROM sessions WHERE member_id IN (SELECT id FROM members WHERE room_id = ?1)",
            "DELETE FROM deliveries WHERE room_id = ?1",
            "DELETE FROM routing_decisions WHERE room_id = ?1",
            "DELETE FROM room_events WHERE room_id = ?1",
            "DELETE FROM messages WHERE room_id = ?1",
            "DELETE FROM child_processes WHERE ended_at IS NOT NULL \
             AND owner IN (SELECT id FROM members WHERE room_id = ?1)",
            "DELETE FROM members WHERE room_id = ?1",
            "DELETE FROM rooms WHERE id = ?1",
        ];
        for statement in statements {
            sqlx::query(statement)
                .bind(room.as_str())
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        self.checkpoint().await;

        let mut deleted = DeletedRoom::default();
        for (id, worktree) in members {
            deleted.members.push(MemberId::from(id));
            deleted
                .worktrees
                .extend(worktree.filter(|path| !path.is_empty()));
        }
        Ok(deleted)
    }
}

impl HubWriter {
    /// `PRAGMA wal_checkpoint(TRUNCATE)` after a delete
    /// ([`Self::delete_room`]). Best effort: it logs a failure or an
    /// incomplete checkpoint and returns nothing.
    async fn checkpoint(&self) {
        let result: Result<(i64, i64, i64), sqlx::Error> =
            sqlx::query_as("PRAGMA wal_checkpoint(TRUNCATE)")
                .fetch_one(&self.writer)
                .await;
        match result {
            Ok((0, _, _)) => {}
            Ok((busy, log, done)) => tracing::warn!(
                busy,
                log,
                done,
                "the checkpoint after a room delete is not complete; old pages stay in the WAL file until the next checkpoint"
            ),
            Err(error) => {
                tracing::warn!(%error, "the checkpoint after a room delete failed");
            }
        }
    }
}

/// Fixtures for the tests of the store. They write only through the store
/// API, so that the tests of the other files write no SQL to the hub tables.
#[cfg(test)]
pub(super) mod testing {
    use super::super::{DATABASE_FILE, HubWriter, Store};
    use super::NewMessage;
    use crate::model::{
        Effort, LaunchEnv, Member, MemberId, MemberKind, MemberState, MemberStatus, MessageKind,
        PermissionPreset, ProviderId, Room, RoomId, RoomState, RoutingState,
    };

    /// A store in a temporary directory, with its hub writer. Keep the
    /// directory: the database is deleted with it.
    pub(in crate::store) async fn open() -> (tempfile::TempDir, Store, HubWriter) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join(DATABASE_FILE)).await.unwrap();
        let writer = store.take_hub_writer().unwrap();
        (dir, store, writer)
    }

    pub(in crate::store) fn room(name: &str) -> Room {
        Room {
            id: RoomId::new_v7(),
            name: name.to_owned(),
            brief: format!("the brief of {name}"),
            repo_path: Some("/work/repo".to_owned()),
            state: RoomState::Running,
            next_seq: 1,
            created_at: 1_700_000_000_000,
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
        }
    }

    pub(in crate::store) fn agent(room: &Room, name: &str) -> Member {
        Member {
            id: MemberId::new_v7(),
            room_id: room.id.clone(),
            name: name.to_owned(),
            kind: MemberKind::Agent,
            role: format!("the role of {name}"),
            is_moderator: false,
            provider: Some(ProviderId::from("fake")),
            model: Some("fake-model".to_owned()),
            effort: Some(Effort::Low),
            prompt: format!("the prompt of {name}"),
            permission_preset: Some(PermissionPreset::FullAuto),
            launch_env: LaunchEnv::Native,
            cwd: Some("/work/repo".to_owned()),
            status: MemberStatus::new(MemberState::Starting),
            joined_seq: 0,
            removed_at: None,
            worktree_path: None,
            branch: None,
            catch_up: Default::default(),
            seen: Default::default(),
            context_policy: crate::model::ContextPolicy::Compact,
            compact_threshold: crate::model::DEFAULT_COMPACT_THRESHOLD,
            prompt_rev: 0,
            adopt_session: None,
            replace_count: 0,
            roster_at: 0,
        }
    }

    pub(in crate::store) fn human(room: &Room) -> Member {
        Member {
            id: MemberId::new_v7(),
            room_id: room.id.clone(),
            name: "human".to_owned(),
            kind: MemberKind::Human,
            role: "the user".to_owned(),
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
            catch_up: Default::default(),
            seen: Default::default(),
            context_policy: crate::model::ContextPolicy::Compact,
            compact_threshold: crate::model::DEFAULT_COMPACT_THRESHOLD,
            prompt_rev: 0,
            adopt_session: None,
            replace_count: 0,
            roster_at: 0,
        }
    }

    pub(in crate::store) fn draft(room: &Room, from: &Member, to: &[&Member]) -> NewMessage {
        NewMessage {
            room_id: room.id.clone(),
            from: from.id.clone(),
            to: to.iter().map(|member| member.id.clone()).collect(),
            kind: MessageKind::Task,
            body: "do the work".to_owned(),
            reply_to: None,
            depth: 0,
            urgent: false,
            routing_state: RoutingState::Addressed,
            sent_in_turn: None,
        }
    }

    /// Appends a message from `from` with a delivery for each member of `to`.
    pub(in crate::store) async fn send(
        writer: &mut HubWriter,
        room: &Room,
        from: &Member,
        to: &[&Member],
    ) -> i64 {
        let recipients: Vec<MemberId> = to.iter().map(|member| member.id.clone()).collect();
        writer
            .append_message(&draft(room, from, to), &recipients)
            .await
            .unwrap()
            .seq
    }
}

#[cfg(test)]
mod tests {
    use super::super::{DATABASE_FILE, Store, StoreError};
    use super::testing::{agent, draft, human, open, room, send};
    use super::*;
    use crate::model::{Effort, MemberError, MemberErrorKind, Route};

    // This test writes to the hub tables with SQL, so it lives in the one file
    // that may do that (`tests/architecture.rs`).
    #[tokio::test]
    async fn the_m1_schema_keeps_its_constraints() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join(DATABASE_FILE)).await.unwrap();
        let mut tx = store.writer.begin().await.unwrap();
        let exec = |sql: &'static str| sqlx::query(sql);
        exec("INSERT INTO rooms (id, name, state, settings_json, created_at) VALUES ('r', 'n', 'running', '{}', 0)")
            .execute(&mut *tx).await.unwrap();
        // The defaults of design 3.1.
        let (next_seq, brief): (i64, String) =
            sqlx::query_as("SELECT next_seq, brief FROM rooms WHERE id = 'r'")
                .fetch_one(&mut *tx)
                .await
                .unwrap();
        assert_eq!((next_seq, brief.as_str()), (1, ""));
        // A second room with the same name is refused.
        assert!(exec("INSERT INTO rooms (id, name, state, settings_json, created_at) VALUES ('r2', 'n', 'running', '{}', 0)")
            .execute(&mut *tx).await.is_err());
        exec("INSERT INTO members (id, room_id, name, kind, role, state, joined_seq) VALUES ('m', 'r', 'a', 'agent', 'x', 'starting', 0)")
            .execute(&mut *tx).await.unwrap();
        let status: String = sqlx::query_scalar("SELECT status_json FROM members WHERE id = 'm'")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(status, "{}");
        // A member name is unique in its room.
        assert!(exec("INSERT INTO members (id, room_id, name, kind, role, state, joined_seq) VALUES ('m2', 'r', 'a', 'agent', 'x', 'starting', 0)")
            .execute(&mut *tx).await.is_err());
        // A member of a room that does not exist is refused (foreign keys).
        assert!(exec("INSERT INTO members (id, room_id, name, kind, role, state, joined_seq) VALUES ('m3', 'nope', 'b', 'agent', 'x', 'starting', 0)")
            .execute(&mut *tx).await.is_err());
        // A delivery needs its message.
        assert!(exec("INSERT INTO deliveries (room_id, seq, recipient, state) VALUES ('r', 1, 'm', 'pending')")
            .execute(&mut *tx).await.is_err());
        exec("INSERT INTO child_processes (id, owner, marker, recorded_at) VALUES ('c', 'm', 'k', 0)")
            .execute(&mut *tx).await.unwrap();
        // launch_env has the default `native`.
        let launch_env: String =
            sqlx::query_scalar("SELECT launch_env FROM members WHERE id = 'm'")
                .fetch_one(&mut *tx)
                .await
                .unwrap();
        assert_eq!(launch_env, "native");
        // reply_to must name a message of the room.
        assert!(exec("INSERT INTO messages (room_id, seq, from_member, to_json, kind, body, reply_to, depth, routing_state, created_at) VALUES ('r', 1, 'm', '[]', 'message', 'b', 9, 0, 'addressed', 0)")
            .execute(&mut *tx).await.is_err());
        // One open session for each member.
        exec("INSERT INTO sessions (id, member_id, vendor_session_id, origin, started_at) VALUES ('s1', 'm', 'v', 'started', 0)")
            .execute(&mut *tx).await.unwrap();
        assert!(exec("INSERT INTO sessions (id, member_id, vendor_session_id, origin, started_at) VALUES ('s2', 'm', 'v', 'started', 0)")
            .execute(&mut *tx).await.is_err());
        exec("UPDATE sessions SET ended_at = 1 WHERE id = 's1'")
            .execute(&mut *tx)
            .await
            .unwrap();
        exec("INSERT INTO sessions (id, member_id, vendor_session_id, origin, started_at) VALUES ('s2', 'm', 'v', 'started', 0)")
            .execute(&mut *tx).await.unwrap();
        let descendants: String =
            sqlx::query_scalar("SELECT descendants_json FROM child_processes WHERE id = 'c'")
                .fetch_one(&mut *tx)
                .await
                .unwrap();
        assert_eq!(descendants, "[]");
        tx.rollback().await.unwrap();
        store.close().await;
    }

    /// The `next_seq` of a room, from the store.
    async fn next_seq(store: &Store, room: &Room) -> Seq {
        store.room(&room.id).await.unwrap().unwrap().next_seq
    }

    #[tokio::test]
    async fn create_room_then_the_reads_return_the_same_values() {
        let (_dir, store, mut writer) = open().await;
        let room = room("alpha");
        let mut moderator = agent(&room, "lead");
        moderator.is_moderator = true;
        moderator.effort = Some(Effort::Max);
        moderator.status = MemberStatus {
            state: MemberState::Error,
            error: Some(MemberError {
                kind: MemberErrorKind::ProviderNotFound,
                message: "not found".to_owned(),
            }),
            route: Some(Route::ApiKey),
            hold: None,
            context: None,
            queued: None,
        };
        let members = vec![human(&room), agent(&room, "impl"), moderator];
        writer.create_room(&room, &members).await.unwrap();

        assert_eq!(store.rooms().await.unwrap(), vec![room.clone()]);
        assert_eq!(store.room(&room.id).await.unwrap(), Some(room.clone()));
        assert_eq!(store.members(&room.id).await.unwrap(), members);
        for member in &members {
            assert_eq!(
                store.member(&member.id).await.unwrap().as_ref(),
                Some(member)
            );
        }
        assert_eq!(store.room(&RoomId::from("none")).await.unwrap(), None);
        assert_eq!(store.member(&MemberId::from("none")).await.unwrap(), None);

        // A second room with the same name is a conflict, and writes nothing.
        let mut same_name = super::testing::room("alpha");
        same_name.created_at += 1;
        let other_members = vec![human(&same_name)];
        let error = writer
            .create_room(&same_name, &other_members)
            .await
            .unwrap_err();
        assert!(matches!(error, StoreError::Conflict(_)), "{error:?}");
        assert_eq!(store.rooms().await.unwrap(), vec![room.clone()]);
        assert_eq!(store.member(&other_members[0].id).await.unwrap(), None);

        // The rooms come in the order of creation.
        let second = super::testing::room("beta");
        writer.create_room(&second, &[]).await.unwrap();
        assert_eq!(store.rooms().await.unwrap(), vec![room, second]);
    }

    #[tokio::test]
    async fn create_room_refuses_two_members_with_one_name_and_writes_nothing() {
        let (_dir, store, mut writer) = open().await;
        let room = room("alpha");
        let members = vec![agent(&room, "impl"), agent(&room, "impl")];
        let error = writer.create_room(&room, &members).await.unwrap_err();
        assert!(matches!(error, StoreError::Conflict(_)), "{error:?}");
        assert_eq!(store.rooms().await.unwrap(), vec![]);
    }

    #[tokio::test]
    async fn append_message_gives_seq_with_no_gap_also_after_a_failed_call() {
        let (_dir, store, mut writer) = open().await;
        let room = room("alpha");
        let (h, a) = (human(&room), agent(&room, "impl"));
        writer
            .create_room(&room, &[h.clone(), a.clone()])
            .await
            .unwrap();

        for expected in 1..=100 {
            assert_eq!(send(&mut writer, &room, &h, &[&a]).await, expected);
        }
        assert_eq!(next_seq(&store, &room).await, 101);

        // A recipient that is not a member of the room.
        let mut stranger = agent(&room, "stranger");
        stranger.id = MemberId::from("not-a-member");
        let error = writer
            .append_message(&draft(&room, &h, &[&a]), &[a.id.clone(), stranger.id])
            .await
            .unwrap_err();
        assert!(matches!(error, StoreError::NotFound(_)), "{error:?}");
        assert_eq!(next_seq(&store, &room).await, 101);
        // Nothing of the failed message is written, also not the delivery
        // for the valid recipient.
        assert_eq!(store.deliveries(&room.id, 101).await.unwrap(), vec![]);
        assert_eq!(
            store.pending_counts(&room.id).await.unwrap(),
            vec![(a.id.clone(), 100)]
        );

        assert_eq!(send(&mut writer, &room, &h, &[&a]).await, 101);
        let seqs: Vec<Seq> = store
            .messages(&room.id, Some(0), 1000, None)
            .await
            .unwrap()
            .iter()
            .map(|message| message.seq)
            .collect();
        assert_eq!(seqs, (1..=101).collect::<Vec<_>>());
    }

    #[tokio::test]
    async fn append_message_refuses_a_member_of_another_room_and_an_unknown_room() {
        let (_dir, store, mut writer) = open().await;
        let (first, second) = (room("alpha"), room("beta"));
        let (h, a) = (human(&first), agent(&first, "impl"));
        let other = agent(&second, "other");
        writer
            .create_room(&first, &[h.clone(), a.clone()])
            .await
            .unwrap();
        writer
            .create_room(&second, std::slice::from_ref(&other))
            .await
            .unwrap();

        let error = writer
            .append_message(
                &draft(&first, &h, &[&other]),
                std::slice::from_ref(&other.id),
            )
            .await
            .unwrap_err();
        assert!(matches!(error, StoreError::NotFound(_)), "{error:?}");
        // A sender of another room.
        let error = writer
            .append_message(&draft(&first, &other, &[&a]), std::slice::from_ref(&a.id))
            .await
            .unwrap_err();
        assert!(matches!(error, StoreError::NotFound(_)), "{error:?}");
        // A room that does not exist.
        let mut ghost = draft(&first, &h, &[&a]);
        ghost.room_id = RoomId::from("ghost");
        let error = writer
            .append_message(&ghost, std::slice::from_ref(&a.id))
            .await
            .unwrap_err();
        assert!(matches!(error, StoreError::NotFound(_)), "{error:?}");
        // A reply to a message that does not exist.
        let mut reply = draft(&first, &h, &[&a]);
        reply.reply_to = Some(7);
        let error = writer
            .append_message(&reply, std::slice::from_ref(&a.id))
            .await
            .unwrap_err();
        assert!(matches!(error, StoreError::NotFound(_)), "{error:?}");
        // A recipient two times.
        let error = writer
            .append_message(&draft(&first, &h, &[&a]), &[a.id.clone(), a.id.clone()])
            .await
            .unwrap_err();
        assert!(matches!(error, StoreError::Conflict(_)), "{error:?}");

        assert_eq!(next_seq(&store, &first).await, 1);
        assert_eq!(
            store.messages(&first.id, None, 10, None).await.unwrap(),
            vec![]
        );
    }

    #[tokio::test]
    async fn append_message_writes_the_message_and_one_pending_delivery_for_each_recipient() {
        let (_dir, store, mut writer) = open().await;
        let room = room("alpha");
        let (h, a, b) = (human(&room), agent(&room, "impl"), agent(&room, "review"));
        writer
            .create_room(&room, &[h.clone(), a.clone(), b.clone()])
            .await
            .unwrap();
        let first = send(&mut writer, &room, &h, &[&a]).await;

        let mut draft = draft(&room, &a, &[&b, &h]);
        draft.kind = MessageKind::Result;
        draft.body = "the result".to_owned();
        draft.reply_to = Some(first);
        draft.depth = 2;
        draft.urgent = true;
        draft.sent_in_turn = Some(TurnId::from("turn-1"));
        let message = writer
            .append_message(&draft, &[b.id.clone(), h.id.clone()])
            .await
            .unwrap();
        assert_eq!(message.seq, 2);
        assert_eq!(message.to, vec![b.id.clone(), h.id.clone()]);
        assert_eq!(message.reply_to, Some(first));
        assert!(message.created_at > 0);

        let stored = store.messages(&room.id, Some(1), 10, None).await.unwrap();
        assert_eq!(stored, vec![message]);

        let deliveries = store.deliveries(&room.id, 2).await.unwrap();
        let expected: Vec<Delivery> = [&b, &h]
            .iter()
            .map(|member| Delivery {
                room_id: room.id.clone(),
                seq: 2,
                recipient: member.id.clone(),
                state: DeliveryState::Pending,
                attempts: 0,
                input_id: None,
                turn_id: None,
                needs_routing: false,
                reflagged: false,
                routed_by: None,
                route_note: None,
            })
            .collect();
        assert_eq!(deliveries, expected);

        // A message with no recipient has no delivery.
        let mut stored_only = super::testing::draft(&room, &a, &[]);
        stored_only.routing_state = RoutingState::NeedsRouting;
        let message = writer.append_message(&stored_only, &[]).await.unwrap();
        assert_eq!(message.seq, 3);
        assert_eq!(store.deliveries(&room.id, 3).await.unwrap(), vec![]);
    }

    #[tokio::test]
    async fn claim_deliveries_takes_the_pending_deliveries_in_seq_order_one_time() {
        let (_dir, store, mut writer) = open().await;
        let room = room("alpha");
        let (h, a, b) = (human(&room), agent(&room, "impl"), agent(&room, "review"));
        writer
            .create_room(&room, &[h.clone(), a.clone(), b.clone()])
            .await
            .unwrap();
        send(&mut writer, &room, &h, &[&a]).await;
        send(&mut writer, &room, &h, &[&b]).await;
        send(&mut writer, &room, &h, &[&a, &b]).await;

        let input = InputId::from("input-1");
        let claimed = writer.claim_deliveries(&a.id, &input).await.unwrap();
        let seqs: Vec<Seq> = claimed
            .iter()
            .map(|(d, m)| {
                assert_eq!(d.seq, m.seq);
                d.seq
            })
            .collect();
        assert_eq!(seqs, vec![1, 3]);
        for (delivery, message) in &claimed {
            assert_eq!(delivery.recipient, a.id);
            assert_eq!(delivery.state, DeliveryState::InTurn);
            assert_eq!(delivery.input_id.as_ref(), Some(&input));
            assert_eq!(message.body, "do the work");
        }
        // The store agrees.
        assert_eq!(
            store.deliveries(&room.id, 1).await.unwrap()[0].state,
            DeliveryState::InTurn
        );
        assert_eq!(store.in_turn_deliveries(&a.id).await.unwrap(), claimed);
        // The deliveries of the other member do not change.
        assert_eq!(
            store.pending_counts(&room.id).await.unwrap(),
            vec![(b.id.clone(), 2)]
        );

        // A second claim finds nothing.
        let again = writer
            .claim_deliveries(&a.id, &InputId::from("input-2"))
            .await
            .unwrap();
        assert_eq!(again, vec![]);
        assert_eq!(store.in_turn_deliveries(&a.id).await.unwrap(), claimed);

        let error = writer
            .claim_deliveries(&MemberId::from("nobody"), &input)
            .await
            .unwrap_err();
        assert!(matches!(error, StoreError::NotFound(_)), "{error:?}");
    }

    #[tokio::test]
    async fn claim_deliveries_returns_nothing_when_the_room_is_not_running() {
        let (_dir, store, mut writer) = open().await;
        let room = room("alpha");
        let (h, a) = (human(&room), agent(&room, "impl"));
        writer
            .create_room(&room, &[h.clone(), a.clone()])
            .await
            .unwrap();
        send(&mut writer, &room, &h, &[&a]).await;

        for state in [RoomState::Paused, RoomState::Closed] {
            writer.set_room_state(&room.id, state, None).await.unwrap();
            assert_eq!(store.room(&room.id).await.unwrap().unwrap().state, state);
            let claimed = writer
                .claim_deliveries(&a.id, &InputId::from("input"))
                .await
                .unwrap();
            assert_eq!(claimed, vec![]);
            assert_eq!(
                store.pending_counts(&room.id).await.unwrap(),
                vec![(a.id.clone(), 1)]
            );
        }

        writer
            .set_room_state(&room.id, RoomState::Running, None)
            .await
            .unwrap();
        let claimed = writer
            .claim_deliveries(&a.id, &InputId::from("input"))
            .await
            .unwrap();
        assert_eq!(claimed.len(), 1);

        let error = writer
            .set_room_state(&RoomId::from("ghost"), RoomState::Closed, None)
            .await
            .unwrap_err();
        assert!(matches!(error, StoreError::NotFound(_)), "{error:?}");
    }

    /// A room with a human and one agent, and `count` messages to the agent.
    async fn one_agent_with(count: usize) -> (tempfile::TempDir, Store, HubWriter, Room, Member) {
        let (dir, store, mut writer) = open().await;
        let room = room("alpha");
        let (h, a) = (human(&room), agent(&room, "impl"));
        writer
            .create_room(&room, &[h.clone(), a.clone()])
            .await
            .unwrap();
        for _ in 0..count {
            send(&mut writer, &room, &h, &[&a]).await;
        }
        (dir, store, writer, room, a)
    }

    #[tokio::test]
    async fn finish_inputs_done_sets_done_and_the_turn_id() {
        let (_dir, store, mut writer, room, a) = one_agent_with(2).await;
        let (first, second) = (InputId::from("in-1"), InputId::from("in-2"));
        writer.claim_deliveries(&a.id, &first).await.unwrap();
        let turn = TurnId::from("turn-1");

        let changed = writer
            .finish_inputs(
                &a.id,
                std::slice::from_ref(&first),
                Some(&turn),
                InputOutcome::Done,
            )
            .await
            .unwrap();
        let expected: Vec<Delivery> = [1, 2]
            .into_iter()
            .map(|seq| Delivery {
                room_id: room.id.clone(),
                seq,
                recipient: a.id.clone(),
                state: DeliveryState::Done,
                attempts: 0,
                input_id: Some(first.clone()),
                turn_id: Some(turn.clone()),
                needs_routing: false,
                reflagged: false,
                routed_by: None,
                route_note: None,
            })
            .collect();
        assert_eq!(changed, expected);
        assert_eq!(
            store.deliveries(&room.id, 2).await.unwrap(),
            vec![expected[1].clone()]
        );

        // A second finish, or a finish of an input that carries nothing,
        // changes nothing.
        for input in [first, second] {
            let changed = writer
                .finish_inputs(
                    &a.id,
                    &[input],
                    Some(&turn),
                    InputOutcome::Retry {
                        count_attempt: true,
                    },
                )
                .await
                .unwrap();
            assert_eq!(changed, vec![]);
        }
        assert_eq!(
            store.deliveries(&room.id, 1).await.unwrap(),
            vec![expected[0].clone()]
        );
    }

    #[tokio::test]
    async fn finish_inputs_touches_only_the_given_inputs_of_the_member() {
        let (_dir, store, mut writer) = open().await;
        let room = room("alpha");
        let (h, a, b) = (human(&room), agent(&room, "impl"), agent(&room, "review"));
        writer
            .create_room(&room, &[h.clone(), a.clone(), b.clone()])
            .await
            .unwrap();
        send(&mut writer, &room, &h, &[&a, &b]).await;
        let input = InputId::from("shared-input");
        writer.claim_deliveries(&a.id, &input).await.unwrap();
        writer.claim_deliveries(&b.id, &input).await.unwrap();
        send(&mut writer, &room, &h, &[&a]).await;
        writer
            .claim_deliveries(&a.id, &InputId::from("other"))
            .await
            .unwrap();

        let changed = writer
            .finish_inputs(
                &a.id,
                std::slice::from_ref(&input),
                None,
                InputOutcome::Done,
            )
            .await
            .unwrap();
        assert_eq!(changed.len(), 1);
        assert_eq!((changed[0].seq, &changed[0].recipient), (1, &a.id));
        assert_eq!(changed[0].turn_id, None);

        let states: Vec<(MemberId, DeliveryState)> = store
            .deliveries(&room.id, 1)
            .await
            .unwrap()
            .into_iter()
            .map(|d| (d.recipient, d.state))
            .collect();
        assert_eq!(
            states,
            vec![
                (a.id.clone(), DeliveryState::Done),
                (b.id.clone(), DeliveryState::InTurn)
            ]
        );
        assert_eq!(
            store.deliveries(&room.id, 2).await.unwrap()[0].state,
            DeliveryState::InTurn
        );
    }

    #[tokio::test]
    async fn finish_inputs_retry_with_no_count_returns_to_pending_with_no_attempt() {
        let (_dir, store, mut writer, room, a) = one_agent_with(1).await;
        for round in 1..=MAX_DELIVERY_ATTEMPTS + 1 {
            let input = InputId::from(format!("in-{round}"));
            writer.claim_deliveries(&a.id, &input).await.unwrap();
            let changed = writer
                .finish_inputs(
                    &a.id,
                    &[input],
                    None,
                    InputOutcome::Retry {
                        count_attempt: false,
                    },
                )
                .await
                .unwrap();
            let expected = Delivery {
                room_id: room.id.clone(),
                seq: 1,
                recipient: a.id.clone(),
                state: DeliveryState::Pending,
                attempts: 0,
                input_id: None,
                turn_id: None,
                needs_routing: false,
                reflagged: false,
                routed_by: None,
                route_note: None,
            };
            assert_eq!(changed, vec![expected.clone()]);
            assert_eq!(store.deliveries(&room.id, 1).await.unwrap(), vec![expected]);
        }
    }

    #[tokio::test]
    async fn finish_inputs_counted_retry_adds_attempts_and_the_third_gives_failed() {
        let (_dir, store, mut writer, room, a) = one_agent_with(1).await;
        assert_eq!(
            MAX_DELIVERY_ATTEMPTS, 3,
            "the acceptance criterion names the third retry"
        );
        for attempt in 1..=MAX_DELIVERY_ATTEMPTS {
            let input = InputId::from(format!("in-{attempt}"));
            let claimed = writer.claim_deliveries(&a.id, &input).await.unwrap();
            assert_eq!(claimed.len(), 1, "attempt {attempt} claims the delivery");
            let changed = writer
                .finish_inputs(
                    &a.id,
                    &[input],
                    None,
                    InputOutcome::Retry {
                        count_attempt: true,
                    },
                )
                .await
                .unwrap();
            let state = if attempt == MAX_DELIVERY_ATTEMPTS {
                DeliveryState::Failed
            } else {
                DeliveryState::Pending
            };
            let expected = Delivery {
                room_id: room.id.clone(),
                seq: 1,
                recipient: a.id.clone(),
                state,
                attempts: attempt,
                input_id: None,
                turn_id: None,
                needs_routing: false,
                reflagged: false,
                routed_by: None,
                route_note: None,
            };
            assert_eq!(changed, vec![expected.clone()]);
            assert_eq!(store.deliveries(&room.id, 1).await.unwrap(), vec![expected]);
        }
        // A failed delivery is not claimed again.
        let claimed = writer
            .claim_deliveries(&a.id, &InputId::from("in-last"))
            .await
            .unwrap();
        assert_eq!(claimed, vec![]);
        assert_eq!(
            store.failed_deliveries(&room.id, 1, 1).await.unwrap(),
            vec![(1, a.id.clone())]
        );
    }

    #[tokio::test]
    async fn recover_resets_in_turn_deliveries_restarts_open_rooms_and_stops_closed_rooms() {
        let (_dir, store, mut writer) = open().await;
        let room = room("alpha");
        let h = human(&room);
        let (fresh, tired, finished, waiting) = (
            agent(&room, "fresh"),
            agent(&room, "tired"),
            agent(&room, "finished"),
            agent(&room, "waiting"),
        );
        let mut removed = agent(&room, "removed");
        removed.removed_at = Some(5);
        writer
            .create_room(
                &room,
                &[
                    h.clone(),
                    fresh.clone(),
                    tired.clone(),
                    finished.clone(),
                    waiting.clone(),
                    removed.clone(),
                ],
            )
            .await
            .unwrap();
        let closed = super::testing::room("closed");
        let (closed_h, sleeper) = (human(&closed), agent(&closed, "sleeper"));
        let mut gone = agent(&closed, "gone");
        gone.removed_at = Some(5);
        writer
            .create_room(&closed, &[closed_h.clone(), sleeper.clone(), gone.clone()])
            .await
            .unwrap();
        writer
            .set_room_state(&closed.id, RoomState::Closed, None)
            .await
            .unwrap();

        // fresh: in_turn with no attempt.
        send(&mut writer, &room, &h, &[&fresh]).await;
        writer
            .claim_deliveries(&fresh.id, &InputId::from("f"))
            .await
            .unwrap();
        // tired: in_turn with two attempts.
        send(&mut writer, &room, &h, &[&tired]).await;
        for round in 0..2 {
            let input = InputId::from(format!("t-{round}"));
            writer.claim_deliveries(&tired.id, &input).await.unwrap();
            writer
                .finish_inputs(
                    &tired.id,
                    &[input],
                    None,
                    InputOutcome::Retry {
                        count_attempt: true,
                    },
                )
                .await
                .unwrap();
        }
        writer
            .claim_deliveries(&tired.id, &InputId::from("t-2"))
            .await
            .unwrap();
        // finished: done.
        send(&mut writer, &room, &h, &[&finished]).await;
        let input = InputId::from("d");
        writer.claim_deliveries(&finished.id, &input).await.unwrap();
        writer
            .finish_inputs(
                &finished.id,
                &[input],
                Some(&TurnId::from("turn")),
                InputOutcome::Done,
            )
            .await
            .unwrap();
        let done_before = store.deliveries(&room.id, 3).await.unwrap();
        // waiting: pending.
        send(&mut writer, &room, &h, &[&waiting]).await;

        let busy = MemberStatus {
            state: MemberState::Error,
            error: Some(MemberError {
                kind: MemberErrorKind::ProcessExited,
                message: "exited".to_owned(),
            }),
            route: Some(Route::Subscription),
            hold: None,
            context: None,
            queued: None,
        };
        for member in [
            &h, &fresh, &tired, &finished, &waiting, &removed, &closed_h, &sleeper, &gone,
        ] {
            writer.set_member_status(&member.id, &busy).await.unwrap();
        }

        let report = writer.recover().await.unwrap();
        assert_eq!(
            report,
            RecoveryReport {
                reset_to_pending: 1,
                failed: 1
            }
        );

        let one = |seq: Seq| {
            let store = store.clone();
            let room = room.id.clone();
            async move { store.deliveries(&room, seq).await.unwrap().remove(0) }
        };
        let reset = one(1).await;
        assert_eq!(
            (reset.state, reset.attempts, reset.input_id),
            (DeliveryState::Pending, 1, None)
        );
        let failed = one(2).await;
        assert_eq!(
            (failed.state, failed.attempts, failed.input_id),
            (DeliveryState::Failed, MAX_DELIVERY_ATTEMPTS, None)
        );
        assert_eq!(store.deliveries(&room.id, 3).await.unwrap(), done_before);
        let pending = one(4).await;
        assert_eq!(
            (pending.state, pending.attempts),
            (DeliveryState::Pending, 0)
        );
        assert_eq!(store.in_turn_deliveries(&fresh.id).await.unwrap(), vec![]);
        assert_eq!(store.in_turn_deliveries(&tired.id).await.unwrap(), vec![]);

        // Each agent of the open room starts again, with no error. M4: it
        // keeps its route (`docs/design-m4.md`, section 6.3), so that the
        // new actor gives no second `RouteChanged`.
        let kept = |state| MemberStatus {
            route: busy.route,
            ..MemberStatus::new(state)
        };
        for member in [&fresh, &tired, &finished, &waiting] {
            let status = store.member(&member.id).await.unwrap().unwrap().status;
            assert_eq!(status, kept(MemberState::Starting), "{}", member.name);
        }
        // Each agent of the closed room is stopped, with no error: it has no
        // process after a crash.
        let status = store.member(&sleeper.id).await.unwrap().unwrap().status;
        assert_eq!(status, kept(MemberState::Stopped));
        // The state column agrees with the status.
        for (member, state) in [
            (&fresh, MemberState::Starting),
            (&sleeper, MemberState::Stopped),
        ] {
            let column: String = sqlx::query_scalar("SELECT state FROM members WHERE id = ?")
                .bind(member.id.as_str())
                .fetch_one(&store.reader)
                .await
                .unwrap();
            assert_eq!(column, state.as_str(), "{}", member.name);
        }
        // The humans and the removed agents keep their status, also in the
        // closed room.
        for member in [&h, &removed, &closed_h, &gone] {
            let status = store.member(&member.id).await.unwrap().unwrap().status;
            assert_eq!(status, busy, "{}", member.name);
        }

        // A second recover finds nothing.
        assert_eq!(writer.recover().await.unwrap(), RecoveryReport::default());
    }

    #[tokio::test]
    async fn set_member_status_round_trips_the_state_the_error_and_the_route() {
        let (_dir, store, mut writer, _room, a) = one_agent_with(0).await;
        let statuses = [
            MemberStatus {
                state: MemberState::Error,
                error: Some(MemberError {
                    kind: MemberErrorKind::LoginNeeded,
                    message: "run the login command".to_owned(),
                }),
                route: Some(Route::Subscription),
                hold: None,
                context: None,
                queued: None,
            },
            MemberStatus {
                state: MemberState::Idle,
                error: None,
                route: Some(Route::ApiKey),
                hold: None,
                context: None,
                queued: None,
            },
            MemberStatus::new(MemberState::Running),
        ];
        for status in statuses {
            writer.set_member_status(&a.id, &status).await.unwrap();
            let member = store.member(&a.id).await.unwrap().unwrap();
            assert_eq!(member.status, status);
            // The other fields do not change.
            assert_eq!(
                Member {
                    status: a.status.clone(),
                    ..member
                },
                a
            );
        }

        let error = writer
            .set_member_status(
                &MemberId::from("nobody"),
                &MemberStatus::new(MemberState::Idle),
            )
            .await
            .unwrap_err();
        assert!(matches!(error, StoreError::NotFound(_)), "{error:?}");
    }

    #[tokio::test]
    async fn finish_inputs_done_a_second_time_changes_nothing() {
        let (_dir, store, mut writer, room, a) = one_agent_with(1).await;
        let input = InputId::from("in-1");
        writer.claim_deliveries(&a.id, &input).await.unwrap();
        let first = TurnId::from("turn-1");
        let done = writer
            .finish_inputs(
                &a.id,
                std::slice::from_ref(&input),
                Some(&first),
                InputOutcome::Done,
            )
            .await
            .unwrap();
        assert_eq!(done.len(), 1);

        // `Done` keeps the input ID, so only the state filter stops a second
        // `Done` from a change of the turn ID.
        let again = writer
            .finish_inputs(
                &a.id,
                std::slice::from_ref(&input),
                Some(&TurnId::from("turn-2")),
                InputOutcome::Done,
            )
            .await
            .unwrap();
        assert_eq!(again, vec![]);
        assert_eq!(store.deliveries(&room.id, 1).await.unwrap(), done);
    }

    #[tokio::test]
    async fn create_room_refuses_a_member_of_another_room_and_writes_nothing() {
        let (_dir, store, mut writer) = open().await;
        let alpha = room("alpha");
        let alpha_human = human(&alpha);
        writer
            .create_room(&alpha, std::slice::from_ref(&alpha_human))
            .await
            .unwrap();

        let beta = super::testing::room("beta");
        let stray = agent(&alpha, "stray");
        let error = writer
            .create_room(&beta, &[human(&beta), stray.clone()])
            .await
            .unwrap_err();
        assert!(matches!(error, StoreError::Conflict(_)), "{error:?}");
        assert_eq!(store.room(&beta.id).await.unwrap(), None);
        assert_eq!(store.members(&alpha.id).await.unwrap(), vec![alpha_human]);
        assert_eq!(store.member(&stray.id).await.unwrap(), None);
    }

    #[tokio::test]
    async fn claim_deliveries_with_a_used_input_returns_only_the_new_deliveries() {
        let (_dir, store, mut writer, room, a) = one_agent_with(1).await;
        let input = InputId::from("in-1");
        let first = writer.claim_deliveries(&a.id, &input).await.unwrap();
        assert_eq!(first.len(), 1);
        let h = store
            .members(&room.id)
            .await
            .unwrap()
            .into_iter()
            .find(|member| member.kind == MemberKind::Human)
            .unwrap();
        send(&mut writer, &room, &h, &[&a]).await;

        let second = writer.claim_deliveries(&a.id, &input).await.unwrap();
        let seqs: Vec<Seq> = second.iter().map(|(delivery, _)| delivery.seq).collect();
        assert_eq!(seqs, vec![2]);
        assert_eq!(second[0].0.input_id.as_ref(), Some(&input));
        assert_eq!(second[0].0.state, DeliveryState::InTurn);
        assert_eq!(store.in_turn_deliveries(&a.id).await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn claim_deliveries_returns_each_message_with_its_delivery() {
        let (_dir, store, mut writer) = open().await;
        let room = room("alpha");
        let (h, a, b) = (human(&room), agent(&room, "impl"), agent(&room, "review"));
        writer
            .create_room(&room, &[h.clone(), a.clone(), b.clone()])
            .await
            .unwrap();
        // Messages with different bodies and senders, so that a wrong join
        // gives a wrong message.
        for (n, from) in [&h, &b, &h].into_iter().enumerate() {
            let mut message = draft(&room, from, &[&a]);
            message.body = format!("body {n}");
            writer
                .append_message(&message, std::slice::from_ref(&a.id))
                .await
                .unwrap();
        }
        let claimed = writer
            .claim_deliveries(&a.id, &InputId::from("in"))
            .await
            .unwrap();
        let stored = store.messages(&room.id, Some(0), 10, None).await.unwrap();
        let messages: Vec<Message> = claimed.into_iter().map(|(_, message)| message).collect();
        assert_eq!(messages, stored);
    }

    #[tokio::test]
    async fn claim_deliveries_takes_only_the_deliveries_of_the_member() {
        let (_dir, store, mut writer) = open().await;
        let room = room("alpha");
        let (h, a, b) = (human(&room), agent(&room, "impl"), agent(&room, "review"));
        writer
            .create_room(&room, &[h.clone(), a.clone(), b.clone()])
            .await
            .unwrap();
        send(&mut writer, &room, &h, &[&b]).await;
        send(&mut writer, &room, &h, &[&a]).await;
        let claimed = writer
            .claim_deliveries(&a.id, &InputId::from("in"))
            .await
            .unwrap();
        let recipients: Vec<&MemberId> = claimed.iter().map(|(d, _)| &d.recipient).collect();
        assert_eq!(recipients, vec![&a.id]);
        assert_eq!(
            store.pending_counts(&room.id).await.unwrap(),
            vec![(b.id.clone(), 1)]
        );
    }

    #[tokio::test]
    async fn append_message_names_the_cause_of_each_refusal() {
        let (_dir, store, mut writer, room, a) = one_agent_with(0).await;
        let h = store
            .members(&room.id)
            .await
            .unwrap()
            .into_iter()
            .find(|member| member.kind == MemberKind::Human)
            .unwrap();
        // A row with the next `seq`, which no store method writes, so that
        // the insert of the message meets the primary key.
        sqlx::query(
            "INSERT INTO messages (room_id, seq, from_member, to_json, kind, body, depth, \
               routing_state, created_at) VALUES (?, 1, ?, '[]', 'message', 'x', 0, 'addressed', 0)",
        )
        .bind(room.id.as_str())
        .bind(h.id.as_str())
        .execute(&store.writer)
        .await
        .unwrap();
        let error = writer
            .append_message(&draft(&room, &h, &[&a]), std::slice::from_ref(&a.id))
            .await
            .unwrap_err();
        let StoreError::Conflict(text) = error else {
            panic!("{error:?}");
        };
        assert!(text.ends_with("exists"), "{text}");
        assert!(!text.contains("reply_to"), "{text}");

        // The failed call left `next_seq` at 1, so step it with a stored row.
        let mut reply = draft(&room, &h, &[&a]);
        reply.reply_to = Some(99);
        sqlx::query("UPDATE rooms SET next_seq = 2 WHERE id = ?")
            .bind(room.id.as_str())
            .execute(&store.writer)
            .await
            .unwrap();
        let error = writer
            .append_message(&reply, std::slice::from_ref(&a.id))
            .await
            .unwrap_err();
        let StoreError::NotFound(text) = error else {
            panic!("{error:?}");
        };
        assert!(text.contains("reply_to"), "{text}");
    }

    #[tokio::test]
    async fn recover_reports_each_count_on_its_own() {
        let (_dir, _store, mut writer) = open().await;
        let room = room("alpha");
        let h = human(&room);
        let (one, two, tired) = (
            agent(&room, "one"),
            agent(&room, "two"),
            agent(&room, "tired"),
        );
        writer
            .create_room(&room, &[h.clone(), one.clone(), two.clone(), tired.clone()])
            .await
            .unwrap();
        for member in [&one, &two] {
            send(&mut writer, &room, &h, &[member]).await;
            writer
                .claim_deliveries(&member.id, &InputId::from(format!("in-{}", member.name)))
                .await
                .unwrap();
        }
        send(&mut writer, &room, &h, &[&tired]).await;
        for round in 0..3 {
            let input = InputId::from(format!("t-{round}"));
            writer.claim_deliveries(&tired.id, &input).await.unwrap();
            if round < 2 {
                writer
                    .finish_inputs(
                        &tired.id,
                        &[input],
                        None,
                        InputOutcome::Retry {
                            count_attempt: true,
                        },
                    )
                    .await
                    .unwrap();
            }
        }
        assert_eq!(
            writer.recover().await.unwrap(),
            RecoveryReport {
                reset_to_pending: 2,
                failed: 1
            }
        );
    }

    #[tokio::test]
    async fn create_room_writes_the_settings_of_the_room() {
        let (_dir, store, mut writer) = open().await;
        let room = room("alpha");
        writer.create_room(&room, &[]).await.unwrap();
        let settings: String = sqlx::query_scalar("SELECT settings_json FROM rooms WHERE id = ?")
            .bind(room.id.as_str())
            .fetch_one(&store.reader)
            .await
            .unwrap();
        let settings: crate::model::RoomSettings = serde_json::from_str(&settings).unwrap();
        assert_eq!(settings, room.settings);
    }

    /// Two rooms, each with a human and an agent, and one message with
    /// `seq` 1 to the agent in each room. The bodies differ.
    async fn two_rooms_with_seq_1() -> (tempfile::TempDir, Store, HubWriter, [(Room, Member); 2]) {
        let (dir, store, mut writer) = open().await;
        let mut pairs = Vec::new();
        for name in ["alpha", "beta"] {
            let room = super::testing::room(name);
            let (h, a) = (human(&room), agent(&room, "impl"));
            writer
                .create_room(&room, &[h.clone(), a.clone()])
                .await
                .unwrap();
            let mut message = draft(&room, &h, &[&a]);
            message.body = format!("for {name}");
            writer
                .append_message(&message, std::slice::from_ref(&a.id))
                .await
                .unwrap();
            pairs.push((room, a));
        }
        let pairs: [(Room, Member); 2] = pairs.try_into().unwrap();
        (dir, store, writer, pairs)
    }

    #[tokio::test]
    async fn claim_deliveries_joins_the_message_of_the_same_room() {
        let (_dir, store, mut writer, [(alpha, a), (beta, b)]) = two_rooms_with_seq_1().await;
        let claimed = writer
            .claim_deliveries(&a.id, &InputId::from("in"))
            .await
            .unwrap();
        assert_eq!(claimed.len(), 1);
        assert_eq!(claimed[0].1.room_id, alpha.id);
        assert_eq!(claimed[0].1.body, "for alpha");
        assert_eq!(
            store.pending_counts(&beta.id).await.unwrap(),
            vec![(b.id.clone(), 1)]
        );
    }

    #[tokio::test]
    async fn each_outcome_changes_only_the_in_turn_deliveries_of_the_member_and_the_inputs() {
        let outcomes = [
            InputOutcome::Done,
            InputOutcome::Retry {
                count_attempt: true,
            },
            InputOutcome::Retry {
                count_attempt: false,
            },
        ];
        for outcome in outcomes {
            let (_dir, store, mut writer) = open().await;
            let room = room("alpha");
            let (h, a, b) = (human(&room), agent(&room, "impl"), agent(&room, "review"));
            writer
                .create_room(&room, &[h.clone(), a.clone(), b.clone()])
                .await
                .unwrap();
            let (shared, other, old) = (
                InputId::from("shared"),
                InputId::from("other"),
                InputId::from("old"),
            );
            // 1: done for `a` with the input `old`, which `Done` keeps.
            send(&mut writer, &room, &h, &[&a]).await;
            writer.claim_deliveries(&a.id, &old).await.unwrap();
            writer
                .finish_inputs(&a.id, std::slice::from_ref(&old), None, InputOutcome::Done)
                .await
                .unwrap();
            // 2: in_turn for `a` and for `b`, both with the input `shared`.
            send(&mut writer, &room, &h, &[&a, &b]).await;
            writer.claim_deliveries(&a.id, &shared).await.unwrap();
            writer.claim_deliveries(&b.id, &shared).await.unwrap();
            // 3: in_turn for `a` with the input `other`.
            send(&mut writer, &room, &h, &[&a]).await;
            writer.claim_deliveries(&a.id, &other).await.unwrap();
            let mut before = Vec::new();
            for seq in 1..=3 {
                before.push(store.deliveries(&room.id, seq).await.unwrap());
            }

            let changed = writer
                .finish_inputs(&a.id, &[shared.clone(), old.clone()], None, outcome)
                .await
                .unwrap();
            let keys: Vec<(Seq, &MemberId)> =
                changed.iter().map(|d| (d.seq, &d.recipient)).collect();
            assert_eq!(keys, vec![(2, &a.id)], "{outcome:?}");

            assert_eq!(
                store.deliveries(&room.id, 1).await.unwrap(),
                before[0],
                "{outcome:?}"
            );
            assert_eq!(
                store.deliveries(&room.id, 3).await.unwrap(),
                before[2],
                "{outcome:?}"
            );
            let second = store.deliveries(&room.id, 2).await.unwrap();
            assert_eq!(second[1], before[1][1], "{outcome:?}: the delivery of b");
            assert_ne!(second[0], before[1][0], "{outcome:?}: the delivery of a");
        }
    }

    /// A room with a human and one agent, and one message to the agent for
    /// each body, in order.
    async fn one_agent_with_bodies(
        bodies: &[String],
    ) -> (tempfile::TempDir, Store, HubWriter, Room, Member, Member) {
        let (dir, store, mut writer) = open().await;
        let room = room("alpha");
        let (h, a) = (human(&room), agent(&room, "impl"));
        writer
            .create_room(&room, &[h.clone(), a.clone()])
            .await
            .unwrap();
        for body in bodies {
            let mut message = draft(&room, &h, &[&a]);
            message.body = body.clone();
            writer
                .append_message(&message, std::slice::from_ref(&a.id))
                .await
                .unwrap();
        }
        (dir, store, writer, room, h, a)
    }

    fn seqs_of(claimed: &[(Delivery, Message)]) -> Vec<Seq> {
        claimed.iter().map(|(delivery, _)| delivery.seq).collect()
    }

    #[tokio::test]
    async fn a_claim_takes_a_batch_up_to_the_limit_and_leaves_the_rest_pending() {
        let half = MAX_TURN_INPUT_BYTES / 2;
        // 1 and 2 fill the limit exactly. 3 is one byte above it.
        let bodies = ["a".repeat(half), "b".repeat(half), "c".to_owned()];
        let (_dir, store, mut writer, room, _h, a) = one_agent_with_bodies(&bodies).await;

        let first = writer
            .claim_deliveries(&a.id, &InputId::from("in-1"))
            .await
            .unwrap();
        assert_eq!(seqs_of(&first), vec![1, 2]);
        assert_eq!(
            store.pending_counts(&room.id).await.unwrap(),
            vec![(a.id.clone(), 1)]
        );
        assert_eq!(
            store.deliveries(&room.id, 3).await.unwrap()[0].state,
            DeliveryState::Pending
        );

        let second = writer
            .claim_deliveries(&a.id, &InputId::from("in-2"))
            .await
            .unwrap();
        assert_eq!(seqs_of(&second), vec![3]);
        assert_eq!(second[0].1.body, "c");
    }

    #[tokio::test]
    async fn a_body_above_the_limit_is_claimed_alone() {
        let bodies = [
            "x".repeat(MAX_TURN_INPUT_BYTES + 1),
            "y".to_owned(),
            "z".to_owned(),
        ];
        let (_dir, store, mut writer, room, _h, a) = one_agent_with_bodies(&bodies).await;

        let first = writer
            .claim_deliveries(&a.id, &InputId::from("in-1"))
            .await
            .unwrap();
        assert_eq!(seqs_of(&first), vec![1]);
        assert_eq!(
            store.pending_counts(&room.id).await.unwrap(),
            vec![(a.id.clone(), 2)]
        );
        // The rest comes with the next claim, in `seq` order.
        let second = writer
            .claim_deliveries(&a.id, &InputId::from("in-2"))
            .await
            .unwrap();
        assert_eq!(seqs_of(&second), vec![2, 3]);
    }

    #[tokio::test]
    async fn the_limit_counts_bytes_and_not_characters() {
        // Each body has fewer characters than half the limit, but more bytes
        // than half the limit: "é" is two bytes in UTF-8.
        let body = "é".repeat(MAX_TURN_INPUT_BYTES / 3);
        assert!(body.chars().count() * 2 <= MAX_TURN_INPUT_BYTES);
        assert!(body.len() * 2 > MAX_TURN_INPUT_BYTES);
        let (_dir, _store, mut writer, _room, _h, a) =
            one_agent_with_bodies(&[body.clone(), body]).await;
        let first = writer
            .claim_deliveries(&a.id, &InputId::from("in-1"))
            .await
            .unwrap();
        assert_eq!(seqs_of(&first), vec![1]);
    }

    #[tokio::test]
    async fn the_limit_counts_only_the_pending_deliveries_of_the_member() {
        let half = MAX_TURN_INPUT_BYTES / 2;
        let (_dir, store, mut writer) = open().await;
        let room = room("alpha");
        let (h, a, b) = (human(&room), agent(&room, "impl"), agent(&room, "review"));
        writer
            .create_room(&room, &[h.clone(), a.clone(), b.clone()])
            .await
            .unwrap();
        let mut big = draft(&room, &h, &[&a, &b]);
        big.body = "a".repeat(half);
        // 1: done for `a`, 2: for `b` only. Neither counts for the claim of `a`.
        writer
            .append_message(&big, std::slice::from_ref(&a.id))
            .await
            .unwrap();
        let done = InputId::from("done");
        writer.claim_deliveries(&a.id, &done).await.unwrap();
        writer
            .finish_inputs(&a.id, std::slice::from_ref(&done), None, InputOutcome::Done)
            .await
            .unwrap();
        writer
            .append_message(&big, std::slice::from_ref(&b.id))
            .await
            .unwrap();
        // 3 and 4: together exactly the limit.
        for _ in 0..2 {
            writer
                .append_message(&big, std::slice::from_ref(&a.id))
                .await
                .unwrap();
        }
        let claimed = writer
            .claim_deliveries(&a.id, &InputId::from("in"))
            .await
            .unwrap();
        assert_eq!(seqs_of(&claimed), vec![3, 4]);
        assert_eq!(
            store.pending_counts(&room.id).await.unwrap(),
            vec![(b.id.clone(), 1)]
        );
    }

    #[tokio::test]
    async fn a_second_claim_with_the_same_input_after_the_limit_returns_only_the_rest() {
        let bodies = ["x".repeat(MAX_TURN_INPUT_BYTES), "y".to_owned()];
        let (_dir, store, mut writer, _room, _h, a) = one_agent_with_bodies(&bodies).await;
        let input = InputId::from("in");
        let first = writer.claim_deliveries(&a.id, &input).await.unwrap();
        assert_eq!(seqs_of(&first), vec![1]);
        let second = writer.claim_deliveries(&a.id, &input).await.unwrap();
        assert_eq!(seqs_of(&second), vec![2]);
        assert_eq!(store.in_turn_deliveries(&a.id).await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn the_limit_counts_only_the_bodies_of_the_room_of_the_member() {
        let (_dir, _store, mut writer) = open().await;
        let (alpha, beta) = (room("alpha"), room("beta"));
        let (h, a) = (human(&alpha), agent(&alpha, "impl"));
        let (h2, b) = (human(&beta), agent(&beta, "other"));
        writer
            .create_room(&alpha, &[h.clone(), a.clone()])
            .await
            .unwrap();
        writer
            .create_room(&beta, &[h2.clone(), b.clone()])
            .await
            .unwrap();
        // `beta` has a message with `seq` 1 and a body of the full limit.
        let mut big = draft(&beta, &h2, &[&b]);
        big.body = "x".repeat(MAX_TURN_INPUT_BYTES);
        writer
            .append_message(&big, std::slice::from_ref(&b.id))
            .await
            .unwrap();
        // `alpha` has two small messages, also from `seq` 1.
        for _ in 0..2 {
            send(&mut writer, &alpha, &h, &[&a]).await;
        }
        let claimed = writer
            .claim_deliveries(&a.id, &InputId::from("in"))
            .await
            .unwrap();
        assert_eq!(seqs_of(&claimed), vec![1, 2]);
    }

    /// The version of the M2 migration.
    fn m2_version() -> i64 {
        crate::store::MIGRATOR
            .iter()
            .find(|migration| migration.description == "m2 rooms")
            .map(|migration| migration.version)
            .unwrap()
    }

    /// The version of the M3 migration.
    fn m3_version() -> i64 {
        crate::store::MIGRATOR
            .iter()
            .find(|migration| migration.description == "m3 sessions")
            .map(|migration| migration.version)
            .unwrap()
    }

    /// The M3 migration on an M2 database (`docs/design-m3.md`, section
    /// 4.1). The test is here because it writes the hub tables. The old
    /// rows read with the defaults, each old session is ready, a room with
    /// an agent on Full auto gets one `FullAutoNotice`, and a second active
    /// member with the same `adopt_session` is refused.
    #[tokio::test]
    async fn the_m3_migration_keeps_the_rows_of_an_m2_database() {
        use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};

        use crate::model::{
            ContextPolicy, DEFAULT_COMPACT_THRESHOLD, MemberId, RoomEventKind, SessionId,
            SessionOrigin,
        };
        use crate::store::MIGRATOR;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(crate::store::DATABASE_FILE);
        {
            let options = SqliteConnectOptions::new()
                .filename(&path)
                .journal_mode(SqliteJournalMode::Wal)
                .foreign_keys(true)
                .create_if_missing(true);
            let pool = SqlitePoolOptions::new()
                .max_connections(1)
                .connect_with(options)
                .await
                .unwrap();
            let m2 = sqlx::migrate::Migrator::with_migrations(
                MIGRATOR
                    .iter()
                    .filter(|migration| migration.version < m3_version())
                    .cloned()
                    .collect(),
            );
            m2.run(&pool).await.unwrap();
            for statement in [
                "INSERT INTO rooms (id, name, state, settings_json, next_seq, created_at) \
                 VALUES ('r', 'room', 'running', '{}', 5, 1)",
                "INSERT INTO rooms (id, name, state, settings_json, next_seq, created_at) \
                 VALUES ('q', 'quiet room', 'running', '{}', 1, 1)",
                "INSERT INTO members (id, room_id, name, kind, role, state, status_json, joined_seq) \
                 VALUES ('h', 'r', 'human', 'human', '', 'idle', '{}', 0)",
                "INSERT INTO members (id, room_id, name, kind, role, provider, permission_preset, \
                 state, status_json, joined_seq) VALUES ('a', 'r', 'impl', 'agent', 'r', 'p', \
                 'full_auto', 'idle', '{}', 0)",
                "INSERT INTO members (id, room_id, name, kind, role, is_moderator, provider, \
                 permission_preset, state, status_json, joined_seq) VALUES ('m', 'r', 'lead', \
                 'agent', 'lead', 1, 'p', 'full_auto', 'idle', '{}', 0)",
                "INSERT INTO members (id, room_id, name, kind, role, provider, permission_preset, \
                 state, status_json, joined_seq, removed_at) VALUES ('x', 'r', 'old', 'agent', \
                 'r', 'p', 'full_auto', 'idle', '{}', 0, 9)",
                "INSERT INTO members (id, room_id, name, kind, role, provider, permission_preset, \
                 state, status_json, joined_seq) VALUES ('e', 'q', 'edit', 'agent', 'r', 'p', \
                 'edit_worktree', 'idle', '{}', 0)",
                "INSERT INTO sessions (id, member_id, vendor_session_id, origin, started_at) \
                 VALUES ('s1', 'a', 'v1', 'started', 7)",
            ] {
                sqlx::query(statement).execute(&pool).await.unwrap();
            }
            pool.close().await;
        }

        let store = Store::open(&path).await.unwrap();
        let agent = store.member(&MemberId::from("a")).await.unwrap().unwrap();
        assert_eq!(agent.context_policy, ContextPolicy::Compact);
        assert_eq!(agent.compact_threshold, DEFAULT_COMPACT_THRESHOLD);
        assert_eq!(agent.prompt_rev, 0);
        assert_eq!(agent.adopt_session, None);
        assert_eq!(agent.seen.prompt, 0);
        assert_eq!(agent.status.context, None);
        assert_eq!(agent.status.queued, None);
        let lead = store.member(&MemberId::from("m")).await.unwrap().unwrap();
        assert_eq!(lead.context_policy, ContextPolicy::Restart);

        // Each old session is ready.
        let facts = store
            .supervisor()
            .start_facts(&MemberId::from("a"))
            .await
            .unwrap();
        let open = facts.open_session.unwrap();
        assert_eq!(open.vendor, SessionId::from("v1"));
        assert_eq!(open.origin, SessionOrigin::Started);
        assert!(open.ready);
        assert_eq!((facts.adopt, facts.handoff_note), (None, None));

        // One notice in the room with agents on Full auto, with the active
        // ones; none in the other room.
        let rows: Vec<(String, i64, String, String)> = sqlx::query_as(
            // The migration of #370 adds its own notice (store/trust.rs).
            "SELECT room_id, at_seq, type, payload_json FROM room_events \
             WHERE type = 'full_auto_notice' ORDER BY id",
        )
        .fetch_all(&store.reader)
        .await
        .unwrap();
        assert_eq!(rows.len(), 1, "{rows:?}");
        let (room, at_seq, kind, payload) = &rows[0];
        assert_eq!(
            (room.as_str(), *at_seq, kind.as_str()),
            ("r", 4, "full_auto_notice")
        );
        let kind: RoomEventKind = serde_json::from_str(&format!(
            "{{\"type\":\"full_auto_notice\",{}",
            &payload[1..]
        ))
        .unwrap();
        let RoomEventKind::FullAutoNotice { mut members } = kind else {
            panic!("{kind:?}");
        };
        members.sort();
        assert_eq!(members, [MemberId::from("a"), MemberId::from("m")]);

        // `one_adopter`: one active member for each adopted session.
        let adopt = "UPDATE members SET adopt_session = 'v9' WHERE id = ?";
        sqlx::query(adopt)
            .bind("a")
            .execute(&store.writer)
            .await
            .unwrap();
        let second = sqlx::query(adopt).bind("m").execute(&store.writer).await;
        assert!(second.is_err(), "{second:?}");
        // A removed member does not count.
        sqlx::query(adopt)
            .bind("x")
            .execute(&store.writer)
            .await
            .unwrap();
        store.close().await;
    }

    /// The migration of #370 on a database of an earlier version. The test
    /// is here because it writes the hub tables.
    /// (`docs/design-m4.md`, section 20.7): no repository is trusted, and
    /// each room with an active agent gets one `RepoTrustNotice` after its
    /// last message. A room with no active agent gets none.
    #[tokio::test]
    async fn the_migration_gives_one_notice_to_each_room_with_an_agent() {
        use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};

        use crate::model::{RoomEventKind, RoomId};
        use crate::store::MIGRATOR;

        let version = MIGRATOR
            .iter()
            .find(|migration| migration.description == "repo trust")
            .map(|migration| migration.version)
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(crate::store::DATABASE_FILE);
        {
            let options = SqliteConnectOptions::new()
                .filename(&path)
                .journal_mode(SqliteJournalMode::Wal)
                .foreign_keys(true)
                .create_if_missing(true);
            let pool = SqlitePoolOptions::new()
                .max_connections(1)
                .connect_with(options)
                .await
                .unwrap();
            let before = sqlx::migrate::Migrator::with_migrations(
                MIGRATOR
                    .iter()
                    .filter(|migration| migration.version < version)
                    .cloned()
                    .collect(),
            );
            before.run(&pool).await.unwrap();
            for statement in [
                "INSERT INTO rooms (id, name, state, settings_json, next_seq, created_at) \
                 VALUES ('r', 'room', 'running', '{}', 5, 1)",
                "INSERT INTO rooms (id, name, state, settings_json, next_seq, created_at) \
                 VALUES ('gone', 'only a removed agent', 'closed', '{}', 3, 1)",
                "INSERT INTO rooms (id, name, state, settings_json, next_seq, created_at) \
                 VALUES ('empty', 'no agent', 'running', '{}', 1, 1)",
                "INSERT INTO members (id, room_id, name, kind, role, provider, permission_preset, \
                 state, status_json, joined_seq) VALUES ('a', 'r', 'impl', 'agent', 'r', 'p', \
                 'ask', 'idle', '{}', 0)",
                "INSERT INTO members (id, room_id, name, kind, role, provider, permission_preset, \
                 state, status_json, joined_seq) VALUES ('b', 'r', 'rev', 'agent', 'r', 'p', \
                 'ask', 'idle', '{}', 0)",
                "INSERT INTO members (id, room_id, name, kind, role, provider, permission_preset, \
                 state, status_json, joined_seq, removed_at) VALUES ('x', 'gone', 'old', 'agent', \
                 'r', 'p', 'ask', 'idle', '{}', 0, 9)",
                "INSERT INTO members (id, room_id, name, kind, role, state, status_json, joined_seq) \
                 VALUES ('h', 'empty', 'human', 'human', '', 'idle', '{}', 0)",
            ] {
                sqlx::query(statement).execute(&pool).await.unwrap();
            }
            pool.close().await;
        }

        let store = Store::open(&path).await.unwrap();
        let events = store
            .room_events(&RoomId::from("r"), None, 10)
            .await
            .unwrap();
        // M5 (`docs/design-m5.md`, section 8.1): the M5 migration adds its
        // own notice, `gate_notice`.
        let events: Vec<_> = events
            .into_iter()
            .filter(|event| event.kind != RoomEventKind::GateNotice)
            .collect();
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(events[0].kind, RoomEventKind::RepoTrustNotice);
        assert_eq!(events[0].at_seq, 4);
        for room in ["gone", "empty"] {
            let events = store
                .room_events(&RoomId::from(room), None, 10)
                .await
                .unwrap();
            assert!(events.is_empty(), "{room}: {events:?}");
        }
        let trusted: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM trusted_repos")
            .fetch_one(&store.reader)
            .await
            .unwrap();
        assert_eq!(trusted, 0);
        store.close().await;
    }

    /// The M2 migration on an M1 database (`docs/design-m2.md`, section
    /// 4.1). The test is here because it writes the hub tables of M1.
    #[tokio::test]
    async fn the_m2_migration_keeps_the_rows_of_an_m1_database() {
        use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};

        use crate::model::{CatchUp, ContextRevs, MemberErrorKind, RoomSettings};
        use crate::store::MIGRATOR;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(crate::store::DATABASE_FILE);
        // An M1 database: only the migrations before M2, with M1 rows.
        {
            let options = SqliteConnectOptions::new()
                .filename(&path)
                .journal_mode(SqliteJournalMode::Wal)
                .foreign_keys(true)
                .create_if_missing(true);
            let pool = SqlitePoolOptions::new()
                .max_connections(1)
                .connect_with(options)
                .await
                .unwrap();
            let m1 = sqlx::migrate::Migrator::with_migrations(
                MIGRATOR
                    .iter()
                    .filter(|migration| migration.version < m2_version())
                    .cloned()
                    .collect(),
            );
            m1.run(&pool).await.unwrap();
            for statement in [
                "INSERT INTO rooms (id, name, state, settings_json, next_seq, created_at) \
                 VALUES ('r', 'room', 'running', '{}', 3, 1)",
                "INSERT INTO members (id, room_id, name, kind, role, state, status_json, joined_seq) \
                 VALUES ('h', 'r', 'human', 'human', '', 'idle', '{}', 0)",
                "INSERT INTO members (id, room_id, name, kind, role, provider, state, status_json, \
                 joined_seq) VALUES ('a', 'r', 'impl', 'agent', 'r', 'p', 'error', \
                 '{\"error\":{\"kind\":\"login_needed\",\"message\":\"log in\"}}', 0)",
                "INSERT INTO messages (room_id, seq, from_member, to_json, kind, body, depth, \
                 routing_state, created_at) VALUES ('r', 1, 'h', '[]', 'message', 'x', 0, \
                 'needs_routing', 2)",
                "INSERT INTO messages (room_id, seq, from_member, to_json, kind, body, depth, \
                 routing_state, created_at) VALUES ('r', 2, 'h', '[\"a\"]', 'message', 'y', 0, \
                 'addressed', 3)",
                "INSERT INTO deliveries (room_id, seq, recipient, state) VALUES ('r', 2, 'a', 'pending')",
            ] {
                sqlx::query(statement).execute(&pool).await.unwrap();
            }
            pool.close().await;
        }

        let store = Store::open(&path).await.unwrap();
        let last = MIGRATOR.iter().map(|m| m.version).max().unwrap();
        assert_eq!(store.schema_version().await.unwrap(), last);
        let room = store.room(&RoomId::from("r")).await.unwrap().unwrap();
        assert_eq!(room.settings, RoomSettings::default());
        assert_eq!(room.pause_reason, None);
        assert!(!room.quiet);
        assert_eq!((room.read_seq, room.turns_used), (0, 0));
        // M5 (`docs/design-m5.md`, section 8.1): the M5 migration adds 1 to
        // the roster revision of a room with an active agent.
        assert_eq!((room.roster_rev, room.brief_rev), (1, 0));
        assert_eq!(room.close_proposal, None);

        let member = store.member(&MemberId::from("a")).await.unwrap().unwrap();
        assert_eq!(member.status.hold, None);
        assert_eq!(
            member.status.error.map(|error| error.kind),
            Some(MemberErrorKind::LoginNeeded)
        );
        assert_eq!(member.catch_up, CatchUp::default());
        assert_eq!(member.seen, ContextRevs::default());

        let messages = store.messages(&room.id, None, 10, None).await.unwrap();
        let states: Vec<RoutingState> = messages
            .iter()
            .map(|message| message.routing_state)
            .collect();
        assert_eq!(states, [RoutingState::NeedsHuman, RoutingState::Addressed]);
        assert_eq!(store.needs_human_count(&room.id).await.unwrap(), 1);

        let deliveries = store.deliveries(&room.id, 2).await.unwrap();
        assert_eq!(deliveries.len(), 1);
        assert!(!deliveries[0].reflagged);
        assert!(!deliveries[0].needs_routing);
        store.close().await;
    }

    // ----- M2 (`docs/design-m2.md`, section 4.2) -----

    /// A room with the human, a moderator and two agents.
    struct M2Room {
        store: Store,
        writer: HubWriter,
        room: Room,
        h: Member,
        lead: Member,
        a: Member,
        b: Member,
        _dir: tempfile::TempDir,
    }

    async fn m2_room() -> M2Room {
        let (dir, store, mut writer) = open().await;
        let room = room("alpha");
        let mut lead = agent(&room, "lead");
        lead.is_moderator = true;
        let (h, a, b) = (human(&room), agent(&room, "impl"), agent(&room, "review"));
        writer
            .create_room(&room, &[h.clone(), lead.clone(), a.clone(), b.clone()])
            .await
            .unwrap();
        M2Room {
            store,
            writer,
            room,
            h,
            lead,
            a,
            b,
            _dir: dir,
        }
    }

    impl M2Room {
        /// A message from `from` with no recipient, in `state`, with one
        /// delivery to each member of `to`.
        async fn post(&mut self, from: &Member, state: RoutingState, to: &[&Member]) -> Seq {
            let mut draft = draft(&self.room, from, &[]);
            draft.routing_state = state;
            let recipients: Vec<MemberId> = to.iter().map(|member| member.id.clone()).collect();
            self.writer
                .append_message(&draft, &recipients)
                .await
                .unwrap()
                .seq
        }

        fn decision(&self, seq: Seq, by: &Member, action: DecisionAction) -> RoutingDecision {
            RoutingDecision {
                room_id: self.room.id.clone(),
                seq,
                decided_by: by.id.clone(),
                action,
                to: Vec::new(),
                note: None,
                decided_at: 1_700_000_000_123,
                notice_seq: None,
            }
        }

        async fn message(&self, seq: Seq) -> Message {
            self.store
                .messages(&self.room.id, Some(seq - 1), 1, None)
                .await
                .unwrap()
                .remove(0)
        }

        async fn room_row(&self) -> Room {
            self.store.room(&self.room.id).await.unwrap().unwrap()
        }

        /// The message, its deliveries and its decisions: each row that a
        /// failed write must keep.
        async fn rows_of(&self, seq: Seq) -> (Message, Vec<Delivery>, Vec<RoutingDecision>) {
            (
                self.message(seq).await,
                self.store.deliveries(&self.room.id, seq).await.unwrap(),
                self.store.decisions(&self.room.id, seq, seq).await.unwrap(),
            )
        }
    }

    fn is_conflict<T: std::fmt::Debug>(result: StoreResult<T>) -> bool {
        matches!(result, Err(StoreError::Conflict(_)))
    }

    fn is_not_found<T: std::fmt::Debug>(result: StoreResult<T>) -> bool {
        matches!(result, Err(StoreError::NotFound(_)))
    }

    #[tokio::test]
    async fn append_message_flags_each_delivery_of_a_needs_routing_message() {
        let mut r = m2_room().await;
        let lead = r.lead.clone();
        let (h, a) = (r.h.clone(), r.a.clone());
        let routed = r.post(&h, RoutingState::NeedsRouting, &[&lead]).await;
        let addressed = r.post(&h, RoutingState::Addressed, &[&a]).await;
        let flags = |deliveries: Vec<Delivery>| -> Vec<bool> {
            deliveries.iter().map(|d| d.needs_routing).collect()
        };
        assert_eq!(
            flags(r.store.deliveries(&r.room.id, routed).await.unwrap()),
            [true]
        );
        assert_eq!(
            flags(r.store.deliveries(&r.room.id, addressed).await.unwrap()),
            [false]
        );
    }

    #[tokio::test]
    async fn decide_writes_the_decision_the_state_and_the_routed_deliveries() {
        let mut r = m2_room().await;
        let (h, lead, a, b) = (r.h.clone(), r.lead.clone(), r.a.clone(), r.b.clone());
        let seq = r.post(&h, RoutingState::NeedsRouting, &[&lead]).await;
        let mut route = r.decision(seq, &lead, DecisionAction::Route);
        route.to = vec![a.id.clone(), b.id.clone()];
        route.note = Some("you own it".to_owned());

        let message = r
            .writer
            .decide(&route, &route.to.clone(), RoutingState::Routed)
            .await
            .unwrap();
        assert_eq!(message.routing_state, RoutingState::Routed);
        assert_eq!(message, r.message(seq).await);
        assert_eq!(
            r.store.decisions(&r.room.id, seq, seq).await.unwrap(),
            vec![route.clone()]
        );
        let deliveries = r.store.deliveries(&r.room.id, seq).await.unwrap();
        let routed: Vec<_> = deliveries
            .iter()
            .filter(|d| d.recipient != lead.id)
            .map(|d| {
                (
                    &d.recipient,
                    d.state,
                    d.needs_routing,
                    d.routed_by.as_ref(),
                    d.route_note.as_deref(),
                )
            })
            .collect();
        let pending = DeliveryState::Pending;
        assert_eq!(
            routed,
            vec![
                (&a.id, pending, false, Some(&lead.id), Some("you own it")),
                (&b.id, pending, false, Some(&lead.id), Some("you own it")),
            ]
        );

        // A second decision, also of the human, is a conflict and changes
        // nothing.
        let before = r.rows_of(seq).await;
        let dismiss = r.decision(seq, &h, DecisionAction::Dismiss);
        assert!(is_conflict(
            r.writer
                .decide(&dismiss, &[], RoutingState::Dismissed)
                .await
        ));
        assert_eq!(r.rows_of(seq).await, before);
    }

    #[tokio::test]
    async fn decide_refuses_each_bad_call_and_writes_nothing() {
        let mut r = m2_room().await;
        let (h, lead, a) = (r.h.clone(), r.lead.clone(), r.a.clone());
        let undecided = r.post(&h, RoutingState::NeedsHuman, &[]).await;
        let addressed = r.post(&h, RoutingState::Addressed, &[&a]).await;
        let dismiss = |seq| r.decision(seq, &lead, DecisionAction::Dismiss);
        let (on_undecided, on_addressed, on_nothing) =
            (dismiss(undecided), dismiss(addressed), dismiss(99));
        let before = (r.rows_of(undecided).await, r.rows_of(addressed).await);

        // A message that is not undecided.
        assert!(is_conflict(
            r.writer
                .decide(&on_addressed, &[], RoutingState::Dismissed)
                .await
        ));
        // A message that does not exist.
        assert!(is_not_found(
            r.writer
                .decide(&on_nothing, &[], RoutingState::Dismissed)
                .await
        ));
        // A dismiss with recipients.
        assert!(is_conflict(
            r.writer
                .decide(
                    &on_undecided,
                    std::slice::from_ref(&a.id),
                    RoutingState::Dismissed
                )
                .await
        ));
        // A recipient that is not a member of the room, after a valid one.
        let mut route = r.decision(undecided, &lead, DecisionAction::Route);
        route.to = vec![a.id.clone(), MemberId::from("stranger")];
        assert!(is_not_found(
            r.writer
                .decide(&route, &route.to.clone(), RoutingState::Routed)
                .await
        ));
        // A recipient two times.
        route.to = vec![a.id.clone(), a.id.clone()];
        assert!(is_conflict(
            r.writer
                .decide(&route, &route.to.clone(), RoutingState::Routed)
                .await
        ));
        // A decider that is not a member of the room.
        let mut stranger = on_undecided.clone();
        stranger.decided_by = MemberId::from("stranger");
        assert!(is_not_found(
            r.writer
                .decide(&stranger, &[], RoutingState::Dismissed)
                .await
        ));
        // A state that does not fit the action, and a reply.
        for (action, state) in [
            (DecisionAction::Dismiss, RoutingState::NeedsHuman),
            (DecisionAction::Dismiss, RoutingState::Routed),
            (DecisionAction::Route, RoutingState::Dismissed),
            (DecisionAction::Route, RoutingState::Addressed),
            (DecisionAction::Reply, RoutingState::Answered),
        ] {
            let decision = r.decision(undecided, &lead, action);
            assert!(
                is_conflict(r.writer.decide(&decision, &[], state).await),
                "{action} {state}"
            );
        }
        // A removed recipient, and a removed decider.
        let b = r.b.clone();
        r.writer.remove_member(&b.id, 5).await.unwrap();
        let mut route = r.decision(undecided, &lead, DecisionAction::Route);
        route.to = vec![a.id.clone(), b.id.clone()];
        assert!(is_conflict(
            r.writer
                .decide(&route, &route.to.clone(), RoutingState::Routed)
                .await
        ));
        let gone = r.decision(undecided, &b, DecisionAction::Dismiss);
        assert!(is_conflict(
            r.writer.decide(&gone, &[], RoutingState::Dismissed).await
        ));
        assert_eq!(
            (r.rows_of(undecided).await, r.rows_of(addressed).await),
            before
        );

        // The first valid decision wins.
        r.writer
            .decide(&on_undecided, &[], RoutingState::Dismissed)
            .await
            .unwrap();
        assert_eq!(
            r.message(undecided).await.routing_state,
            RoutingState::Dismissed
        );
    }

    /// The state of the needs-routing delivery of the moderator when the
    /// human routes the message to the moderator.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum ModeratorHas {
        Pending,
        /// `pending` again after a re-flag (`reflagged = 1`).
        Reflagged,
        /// In a turn, after one counted retry (`attempts = 1`).
        InTurn,
        Done,
        Failed,
    }

    /// The input of the turn that holds the delivery in `ModeratorHas::InTurn`.
    const RUNNING: &str = "running";

    /// The human routes a rule-4 message to `b` and to the moderator, while
    /// the delivery of the moderator is in `has`. Returns the room, the
    /// `seq`, and the delivery of the moderator before the route.
    async fn route_to_the_moderator(has: ModeratorHas) -> (M2Room, Seq, Delivery) {
        let mut r = m2_room().await;
        let (h, lead, a) = (r.h.clone(), r.lead.clone(), r.a.clone());
        let seq = r.post(&a, RoutingState::NeedsRouting, &[&lead]).await;
        let (done, retry) = (
            InputOutcome::Done,
            InputOutcome::Retry {
                count_attempt: true,
            },
        );
        let turns: Vec<InputOutcome> = match has {
            ModeratorHas::Pending => vec![],
            ModeratorHas::Reflagged | ModeratorHas::Done => vec![done],
            ModeratorHas::InTurn => vec![retry],
            ModeratorHas::Failed => vec![retry; MAX_DELIVERY_ATTEMPTS as usize],
        };
        for (round, outcome) in turns.into_iter().enumerate() {
            let input = InputId::from(format!("in-{round}"));
            r.writer.claim_deliveries(&lead.id, &input).await.unwrap();
            r.writer
                .finish_inputs(&lead.id, &[input], Some(&TurnId::from("t")), outcome)
                .await
                .unwrap();
        }
        if has == ModeratorHas::Reflagged {
            assert!(r.writer.reflag(&r.room.id, seq, &lead.id).await.unwrap());
        }
        if has == ModeratorHas::InTurn {
            r.writer
                .claim_deliveries(&lead.id, &InputId::from(RUNNING))
                .await
                .unwrap();
        }
        let before = r.store.deliveries(&r.room.id, seq).await.unwrap().remove(0);

        // `a` is the sender, so the hub leaves it out of `all`: the route
        // goes to `b` and to the moderator.
        let mut route = r.decision(seq, &h, DecisionAction::Route);
        route.to = vec![r.b.id.clone(), lead.id.clone()];
        route.note = Some("both of you".to_owned());
        r.writer
            .decide(&route, &route.to.clone(), RoutingState::Routed)
            .await
            .unwrap();
        (r, seq, before)
    }

    /// The delivery of a member, from the store.
    async fn delivery_of(r: &M2Room, seq: Seq, member: &Member) -> Delivery {
        r.store
            .deliveries(&r.room.id, seq)
            .await
            .unwrap()
            .into_iter()
            .find(|d| d.recipient == member.id)
            .unwrap()
    }

    #[tokio::test]
    async fn a_route_to_the_moderator_makes_its_delivery_a_new_routed_delivery_in_each_state() {
        for has in [
            ModeratorHas::Pending,
            ModeratorHas::Reflagged,
            ModeratorHas::InTurn,
            ModeratorHas::Done,
            ModeratorHas::Failed,
        ] {
            let (mut r, seq, before) = route_to_the_moderator(has).await;
            // Each case starts from a row that the route must change.
            match has {
                ModeratorHas::Reflagged => assert!(before.reflagged),
                ModeratorHas::InTurn => {
                    assert_eq!((before.state, before.attempts), (DeliveryState::InTurn, 1))
                }
                ModeratorHas::Failed => assert_eq!(before.state, DeliveryState::Failed),
                ModeratorHas::Pending | ModeratorHas::Done => {}
            }
            let lead = r.lead.clone();
            let routed = delivery_of(&r, seq, &lead).await;
            assert_eq!(
                (
                    routed.state,
                    routed.attempts,
                    routed.input_id.clone(),
                    routed.turn_id.clone(),
                    routed.needs_routing,
                    routed.reflagged,
                ),
                (DeliveryState::Pending, 0, None, None, false, false),
                "{has:?} (before: {before:?})"
            );
            assert_eq!(routed.routed_by.as_ref(), Some(&r.h.id), "{has:?}");
            assert_eq!(routed.route_note.as_deref(), Some("both of you"), "{has:?}");

            if has == ModeratorHas::InTurn {
                // The running turn ends with `Done` or with `Retry`: its
                // finish does not touch the routed delivery.
                for outcome in [
                    InputOutcome::Done,
                    InputOutcome::Retry {
                        count_attempt: true,
                    },
                ] {
                    let changed = r
                        .writer
                        .finish_inputs(
                            &lead.id,
                            &[InputId::from(RUNNING)],
                            Some(&TurnId::from("t")),
                            outcome,
                        )
                        .await
                        .unwrap();
                    assert_eq!(changed, vec![], "{outcome:?}");
                    assert_eq!(delivery_of(&r, seq, &lead).await, routed, "{outcome:?}");
                }
            }

            // `close_decided` keeps it, and the next claim gives it with the
            // route note.
            assert_eq!(r.writer.close_decided(&lead.id).await.unwrap(), 0);
            let claimed = r
                .writer
                .claim_deliveries(&lead.id, &InputId::from("routed"))
                .await
                .unwrap();
            assert_eq!(claimed.len(), 1, "{has:?}");
            assert_eq!(claimed[0].0.routed_by.as_ref(), Some(&r.h.id));
            assert_eq!(claimed[0].0.route_note.as_deref(), Some("both of you"));

            // `b` gets a new routed delivery, and the message has one row
            // for each recipient.
            let b = r.b.clone();
            let other = delivery_of(&r, seq, &b).await;
            assert_eq!(
                (other.state, other.routed_by.as_ref()),
                (DeliveryState::Pending, Some(&r.h.id))
            );
            assert_eq!(r.store.deliveries(&r.room.id, seq).await.unwrap().len(), 2);
        }
    }

    #[tokio::test]
    async fn append_reply_writes_the_message_the_decision_and_answered_or_nothing() {
        let mut r = m2_room().await;
        let (h, lead, a) = (r.h.clone(), r.lead.clone(), r.a.clone());
        let question = r.post(&a, RoutingState::NeedsRouting, &[&lead]).await;
        let mut reply = draft(&r.room, &lead, &[&a]);
        reply.reply_to = Some(question);
        let decision = r.decision(question, &lead, DecisionAction::Reply);

        // A failure of the message part writes no decision either.
        let error = r
            .writer
            .append_reply(&reply, &[MemberId::from("stranger")], &decision)
            .await
            .unwrap_err();
        assert!(matches!(error, StoreError::NotFound(_)), "{error:?}");
        assert_eq!(r.room_row().await.next_seq, question + 1);
        assert_eq!(
            r.message(question).await.routing_state,
            RoutingState::NeedsRouting
        );
        assert_eq!(r.store.decisions(&r.room.id, 1, 9).await.unwrap(), vec![]);

        let message = r
            .writer
            .append_reply(&reply, std::slice::from_ref(&a.id), &decision)
            .await
            .unwrap();
        assert_eq!(message.seq, question + 1);
        assert_eq!(message.reply_to, Some(question));
        assert_eq!(r.message(message.seq).await, message);
        assert_eq!(
            r.message(question).await.routing_state,
            RoutingState::Answered
        );
        assert_eq!(
            r.store.decisions(&r.room.id, 1, 9).await.unwrap(),
            vec![decision.clone()]
        );
        assert_eq!(
            r.store
                .deliveries(&r.room.id, message.seq)
                .await
                .unwrap()
                .len(),
            1
        );

        // A second answer of the human: `Conflict`, and no message.
        let mut again = draft(&r.room, &h, &[&a]);
        again.reply_to = Some(question);
        let second = r.decision(question, &h, DecisionAction::Reply);
        assert!(is_conflict(
            r.writer
                .append_reply(&again, std::slice::from_ref(&a.id), &second)
                .await
        ));
        assert_eq!(r.room_row().await.next_seq, message.seq + 1);
        assert_eq!(
            r.store.decisions(&r.room.id, 1, 9).await.unwrap(),
            vec![decision]
        );
    }

    #[tokio::test]
    async fn append_reply_refuses_a_decision_that_does_not_fit_the_draft() {
        let mut r = m2_room().await;
        let (lead, a) = (r.lead.clone(), r.a.clone());
        let question = r.post(&a, RoutingState::NeedsHuman, &[]).await;
        let mut reply = draft(&r.room, &lead, &[&a]);
        reply.reply_to = Some(question);
        let recipients = std::slice::from_ref(&a.id);

        let route = r.decision(question, &lead, DecisionAction::Route);
        assert!(is_conflict(
            r.writer.append_reply(&reply, recipients, &route).await
        ));
        let mut other = reply.clone();
        other.reply_to = None;
        let decision = r.decision(question, &lead, DecisionAction::Reply);
        assert!(is_conflict(
            r.writer.append_reply(&other, recipients, &decision).await
        ));
        // A reply to a message that does not exist.
        let mut missing = reply.clone();
        missing.reply_to = Some(42);
        let decision = r.decision(42, &lead, DecisionAction::Reply);
        assert!(is_not_found(
            r.writer.append_reply(&missing, recipients, &decision).await
        ));
        // A reply to a message that is not undecided.
        let addressed = r.post(&a, RoutingState::Addressed, &[&lead]).await;
        let mut late = reply.clone();
        late.reply_to = Some(addressed);
        let decision = r.decision(addressed, &lead, DecisionAction::Reply);
        assert!(is_conflict(
            r.writer.append_reply(&late, recipients, &decision).await
        ));

        assert_eq!(r.room_row().await.next_seq, addressed + 1);
        assert_eq!(r.store.decisions(&r.room.id, 1, 9).await.unwrap(), vec![]);
    }

    #[tokio::test]
    async fn remove_member_fails_the_pending_deliveries_and_returns_their_seq() {
        let mut r = m2_room().await;
        let (h, a, b) = (r.h.clone(), r.a.clone(), r.b.clone());
        let first = send(&mut r.writer, &r.room, &h, &[&a]).await;
        r.writer
            .claim_deliveries(&a.id, &InputId::from("in"))
            .await
            .unwrap();
        let second = send(&mut r.writer, &r.room, &h, &[&a, &b]).await;
        let third = send(&mut r.writer, &r.room, &h, &[&a]).await;
        let rev = r.room_row().await.roster_rev;

        let failed = r.writer.remove_member(&a.id, 77).await.unwrap();
        assert_eq!(failed, vec![second, third]);
        assert_eq!(r.room_row().await.roster_rev, rev + 1);
        let removed = r.store.member(&a.id).await.unwrap().unwrap();
        assert_eq!(removed.removed_at, Some(77));
        let state_of = |deliveries: Vec<Delivery>, member: &Member| {
            deliveries
                .into_iter()
                .find(|d| d.recipient == member.id)
                .map(|d| d.state)
        };
        // The delivery in a turn stays: its turn ends with `finish_inputs`.
        assert_eq!(
            state_of(r.store.deliveries(&r.room.id, first).await.unwrap(), &a),
            Some(DeliveryState::InTurn)
        );
        let at_second = r.store.deliveries(&r.room.id, second).await.unwrap();
        assert_eq!(state_of(at_second.clone(), &a), Some(DeliveryState::Failed));
        assert_eq!(state_of(at_second, &b), Some(DeliveryState::Pending));

        // A second remove and an unknown member change nothing.
        assert!(is_conflict(r.writer.remove_member(&a.id, 88).await));
        assert!(is_not_found(
            r.writer.remove_member(&MemberId::from("none"), 88).await
        ));
        assert_eq!(r.room_row().await.roster_rev, rev + 1);
        assert_eq!(
            r.store.member(&a.id).await.unwrap().unwrap().removed_at,
            Some(77)
        );

        // A removed member gets no new message.
        let next = r.room_row().await.next_seq;
        assert!(is_conflict(
            r.writer
                .append_message(&draft(&r.room, &h, &[&a]), std::slice::from_ref(&a.id))
                .await
        ));
        assert_eq!(r.room_row().await.next_seq, next);
        // A removed member claims nothing, and a retry of its turn fails
        // the delivery with no attempt.
        assert_eq!(
            r.writer
                .claim_deliveries(&a.id, &InputId::from("in-2"))
                .await
                .unwrap(),
            vec![]
        );
        let changed = r
            .writer
            .finish_inputs(
                &a.id,
                &[InputId::from("in")],
                None,
                InputOutcome::Retry {
                    count_attempt: false,
                },
            )
            .await
            .unwrap();
        let changed: Vec<_> = changed
            .iter()
            .map(|d| (d.seq, d.state, d.attempts, d.input_id.clone()))
            .collect();
        assert_eq!(changed, vec![(first, DeliveryState::Failed, 0, None)]);
    }

    #[tokio::test]
    async fn recover_fails_an_in_turn_delivery_of_a_removed_member_with_no_attempt() {
        let mut r = m2_room().await;
        let (h, a, b) = (r.h.clone(), r.a.clone(), r.b.clone());
        let seq = send(&mut r.writer, &r.room, &h, &[&a, &b]).await;
        for member in [&a, &b] {
            r.writer
                .claim_deliveries(&member.id, &InputId::from(member.name.as_str()))
                .await
                .unwrap();
        }
        r.writer.remove_member(&a.id, 5).await.unwrap();
        // A stopped member of a closed room stays stopped.
        let closed = super::testing::room("closed");
        let sleeper = agent(&closed, "sleeper");
        r.writer
            .create_room(&closed, std::slice::from_ref(&sleeper))
            .await
            .unwrap();
        r.writer
            .set_room_state(&closed.id, RoomState::Closed, None)
            .await
            .unwrap();
        let stopped = MemberStatus::new(MemberState::Stopped);
        r.writer
            .set_member_status(&sleeper.id, &stopped)
            .await
            .unwrap();

        let report = r.writer.recover().await.unwrap();
        assert_eq!(
            report,
            RecoveryReport {
                reset_to_pending: 1,
                failed: 1
            }
        );
        let deliveries: Vec<_> = r
            .store
            .deliveries(&r.room.id, seq)
            .await
            .unwrap()
            .into_iter()
            .map(|d| (d.recipient, d.state, d.attempts, d.input_id))
            .collect();
        assert_eq!(
            deliveries,
            vec![
                (a.id.clone(), DeliveryState::Failed, 0, None),
                (b.id.clone(), DeliveryState::Pending, 1, None),
            ]
        );
        assert_eq!(
            r.store.member(&sleeper.id).await.unwrap().unwrap().status,
            stopped
        );
    }

    #[tokio::test]
    async fn reflag_puts_a_done_needs_routing_delivery_back_one_time() {
        let mut r = m2_room().await;
        let (h, lead) = (r.h.clone(), r.lead.clone());
        let seq = r.post(&h, RoutingState::NeedsRouting, &[&lead]).await;
        let input = InputId::from("in");
        r.writer.claim_deliveries(&lead.id, &input).await.unwrap();
        // Not done yet: nothing to re-flag.
        assert!(!r.writer.reflag(&r.room.id, seq, &lead.id).await.unwrap());
        r.writer
            .finish_inputs(
                &lead.id,
                std::slice::from_ref(&input),
                Some(&TurnId::from("t")),
                InputOutcome::Done,
            )
            .await
            .unwrap();

        assert!(r.writer.reflag(&r.room.id, seq, &lead.id).await.unwrap());
        let delivery = r.store.deliveries(&r.room.id, seq).await.unwrap().remove(0);
        assert_eq!(
            (
                delivery.state,
                delivery.reflagged,
                delivery.input_id,
                delivery.turn_id
            ),
            (DeliveryState::Pending, true, None, None)
        );
        // The second turn ends it: no second re-flag.
        let input = InputId::from("in-2");
        r.writer.claim_deliveries(&lead.id, &input).await.unwrap();
        r.writer
            .finish_inputs(&lead.id, &[input], None, InputOutcome::Done)
            .await
            .unwrap();
        assert!(!r.writer.reflag(&r.room.id, seq, &lead.id).await.unwrap());
        assert_eq!(
            r.store.deliveries(&r.room.id, seq).await.unwrap()[0].state,
            DeliveryState::Done
        );
    }

    #[tokio::test]
    async fn reflag_leaves_a_decided_message_and_an_addressed_delivery() {
        let mut r = m2_room().await;
        let (h, lead) = (r.h.clone(), r.lead.clone());
        let decided = r.post(&h, RoutingState::NeedsRouting, &[&lead]).await;
        let addressed = r.post(&h, RoutingState::Addressed, &[&lead]).await;
        let input = InputId::from("in");
        r.writer.claim_deliveries(&lead.id, &input).await.unwrap();
        r.writer
            .finish_inputs(&lead.id, &[input], None, InputOutcome::Done)
            .await
            .unwrap();
        let dismiss = r.decision(decided, &h, DecisionAction::Dismiss);
        r.writer
            .decide(&dismiss, &[], RoutingState::Dismissed)
            .await
            .unwrap();
        assert!(
            !r.writer
                .reflag(&r.room.id, decided, &lead.id)
                .await
                .unwrap()
        );
        assert!(
            !r.writer
                .reflag(&r.room.id, addressed, &lead.id)
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn reflag_does_not_bring_back_a_delivery_of_a_removed_moderator() {
        let mut r = m2_room().await;
        let (h, lead) = (r.h.clone(), r.lead.clone());
        let seq = r.post(&h, RoutingState::NeedsRouting, &[&lead]).await;
        let input = InputId::from("in");
        r.writer.claim_deliveries(&lead.id, &input).await.unwrap();
        // The moderator is removed while its turn runs, and the turn ends
        // with `Done`.
        r.writer.remove_member(&lead.id, 5).await.unwrap();
        r.writer
            .set_routing_state(
                &r.room.id,
                seq,
                RoutingState::NeedsRouting,
                RoutingState::NeedsHuman,
            )
            .await
            .unwrap();
        r.writer
            .finish_inputs(&lead.id, &[input], None, InputOutcome::Done)
            .await
            .unwrap();
        assert!(!r.writer.reflag(&r.room.id, seq, &lead.id).await.unwrap());
        assert_eq!(delivery_of(&r, seq, &lead).await.state, DeliveryState::Done);
    }

    #[tokio::test]
    async fn close_decided_keeps_a_routed_delivery_of_a_decided_message() {
        let mut r = m2_room().await;
        let (h, lead, a) = (r.h.clone(), r.lead.clone(), r.a.clone());
        let seq = r.post(&h, RoutingState::NeedsRouting, &[&lead]).await;
        let mut route = r.decision(seq, &lead, DecisionAction::Route);
        route.to = vec![a.id.clone()];
        r.writer
            .decide(&route, &route.to.clone(), RoutingState::Routed)
            .await
            .unwrap();
        // The routed delivery of `a` is work: it stays `pending`.
        assert_eq!(r.writer.close_decided(&a.id).await.unwrap(), 0);
        let routed = delivery_of(&r, seq, &a).await;
        assert_eq!(
            (routed.state, routed.needs_routing),
            (DeliveryState::Pending, false)
        );
        // The needs-routing delivery of the moderator closes.
        assert_eq!(r.writer.close_decided(&lead.id).await.unwrap(), 1);
        assert_eq!(delivery_of(&r, seq, &lead).await.state, DeliveryState::Done);
    }

    #[tokio::test]
    async fn close_decided_closes_only_the_pending_needs_routing_deliveries_of_decided_messages() {
        let mut r = m2_room().await;
        let (h, lead) = (r.h.clone(), r.lead.clone());
        let decided = r.post(&h, RoutingState::NeedsRouting, &[&lead]).await;
        let open = r.post(&h, RoutingState::NeedsRouting, &[&lead]).await;
        let addressed = r.post(&h, RoutingState::Addressed, &[&lead]).await;
        let dismiss = r.decision(decided, &h, DecisionAction::Dismiss);
        r.writer
            .decide(&dismiss, &[], RoutingState::Dismissed)
            .await
            .unwrap();

        assert_eq!(r.writer.close_decided(&lead.id).await.unwrap(), 1);
        let state = |seq| {
            let store = r.store.clone();
            let room = r.room.id.clone();
            async move { store.deliveries(&room, seq).await.unwrap().remove(0) }
        };
        let closed = state(decided).await;
        assert_eq!((closed.state, closed.turn_id), (DeliveryState::Done, None));
        assert_eq!(state(open).await.state, DeliveryState::Pending);
        assert_eq!(state(addressed).await.state, DeliveryState::Pending);
        assert_eq!(r.writer.close_decided(&lead.id).await.unwrap(), 0);
    }

    /// The writes of a decided `needs_routing` row use the literal `'done'`.
    #[test]
    fn the_literal_done_is_the_text_of_the_done_state() {
        assert_eq!(DeliveryState::Done.as_str(), "done");
    }

    /// A retry never puts a `needs_routing` delivery of a decided message
    /// back to `pending`, and never fails it: it is `done` with no attempt
    /// and no turn (`docs/design-m2.md`, section 5.4; review of PR #261).
    #[tokio::test]
    async fn a_retry_closes_the_needs_routing_delivery_of_a_decided_message() {
        let mut r = m2_room().await;
        let (h, lead) = (r.h.clone(), r.lead.clone());
        let decided = r.post(&h, RoutingState::NeedsRouting, &[&lead]).await;
        let open = r.post(&h, RoutingState::NeedsRouting, &[&lead]).await;
        let counted = InputOutcome::Retry {
            count_attempt: true,
        };
        for index in 0..2 {
            let input = InputId::from(format!("in-{index}"));
            r.writer.claim_deliveries(&lead.id, &input).await.unwrap();
            r.writer
                .finish_inputs(&lead.id, &[input], None, counted)
                .await
                .unwrap();
        }
        // The third attempt: the decided row is closed, the other one fails.
        let input = InputId::from("in-2");
        r.writer.claim_deliveries(&lead.id, &input).await.unwrap();
        let dismiss = r.decision(decided, &h, DecisionAction::Dismiss);
        r.writer
            .decide(&dismiss, &[], RoutingState::Dismissed)
            .await
            .unwrap();
        let changed = r
            .writer
            .finish_inputs(&lead.id, &[input], Some(&TurnId::from("t")), counted)
            .await
            .unwrap();
        let states: Vec<(Seq, DeliveryState)> = changed
            .iter()
            .map(|delivery| (delivery.seq, delivery.state))
            .collect();
        assert_eq!(
            states,
            [
                (decided, DeliveryState::Done),
                (open, DeliveryState::Failed)
            ]
        );
        let closed = delivery_of(&r, decided, &lead).await;
        assert_eq!(
            (closed.attempts, closed.input_id, closed.turn_id),
            (2, None, None)
        );

        // A retry with no attempt closes it too.
        let second = r.post(&h, RoutingState::NeedsRouting, &[&lead]).await;
        let input = InputId::from("in-3");
        r.writer.claim_deliveries(&lead.id, &input).await.unwrap();
        let dismiss = r.decision(second, &h, DecisionAction::Dismiss);
        r.writer
            .decide(&dismiss, &[], RoutingState::Dismissed)
            .await
            .unwrap();
        r.writer
            .finish_inputs(
                &lead.id,
                &[input],
                None,
                InputOutcome::Retry {
                    count_attempt: false,
                },
            )
            .await
            .unwrap();
        let closed = delivery_of(&r, second, &lead).await;
        assert_eq!(
            (closed.state, closed.attempts, closed.input_id),
            (DeliveryState::Done, 0, None)
        );
    }

    /// `recover`, the remove of the moderator and a retry of the removed
    /// moderator close the `needs_routing` delivery of a decided message:
    /// it is not `pending` and not `failed` (review of PR #261).
    #[tokio::test]
    async fn recover_and_remove_close_the_needs_routing_delivery_of_a_decided_message() {
        let mut r = m2_room().await;
        let (h, lead) = (r.h.clone(), r.lead.clone());
        let dismiss = |r: &M2Room, seq| r.decision(seq, &h, DecisionAction::Dismiss);

        // `in_turn` at a crash.
        let crashed = r.post(&h, RoutingState::NeedsRouting, &[&lead]).await;
        r.writer
            .claim_deliveries(&lead.id, &InputId::from("in-1"))
            .await
            .unwrap();
        let decision = dismiss(&r, crashed);
        r.writer
            .decide(&decision, &[], RoutingState::Dismissed)
            .await
            .unwrap();
        // `pending` at a crash between the decision and `close_decided`
        // (issue #262).
        let unclosed = r.post(&h, RoutingState::NeedsRouting, &[&lead]).await;
        let decision = dismiss(&r, unclosed);
        r.writer
            .decide(&decision, &[], RoutingState::Dismissed)
            .await
            .unwrap();
        assert_eq!(r.writer.recover().await.unwrap(), RecoveryReport::default());
        let closed = delivery_of(&r, crashed, &lead).await;
        assert_eq!(
            (closed.state, closed.attempts, closed.input_id),
            (DeliveryState::Done, 0, None)
        );
        let closed = delivery_of(&r, unclosed, &lead).await;
        assert_eq!(
            (closed.state, closed.attempts, closed.turn_id),
            (DeliveryState::Done, 0, None)
        );

        // `in_turn` at the remove: the retry of the stop closes it.
        let running = r.post(&h, RoutingState::NeedsRouting, &[&lead]).await;
        let other = r.post(&h, RoutingState::NeedsRouting, &[&lead]).await;
        let input = InputId::from("in-2");
        r.writer.claim_deliveries(&lead.id, &input).await.unwrap();
        let decision = dismiss(&r, running);
        r.writer
            .decide(&decision, &[], RoutingState::Dismissed)
            .await
            .unwrap();
        // `pending` at the remove.
        let waiting = r.post(&h, RoutingState::NeedsRouting, &[&lead]).await;
        let undecided = r.post(&h, RoutingState::NeedsRouting, &[&lead]).await;
        let decision = dismiss(&r, waiting);
        r.writer
            .decide(&decision, &[], RoutingState::Dismissed)
            .await
            .unwrap();

        let failed = r.writer.remove_member(&lead.id, 5).await.unwrap();
        assert_eq!(failed, [undecided]);
        assert_eq!(
            delivery_of(&r, waiting, &lead).await.state,
            DeliveryState::Done
        );
        assert_eq!(
            delivery_of(&r, undecided, &lead).await.state,
            DeliveryState::Failed
        );
        r.writer
            .finish_inputs(
                &lead.id,
                &[input],
                None,
                InputOutcome::Retry {
                    count_attempt: true,
                },
            )
            .await
            .unwrap();
        assert_eq!(
            delivery_of(&r, running, &lead).await.state,
            DeliveryState::Done
        );
        assert_eq!(
            delivery_of(&r, other, &lead).await.state,
            DeliveryState::Failed
        );
    }

    #[tokio::test]
    async fn release_capped_sets_depth_0_the_state_and_the_deliveries() {
        let mut r = m2_room().await;
        let (h, a, b, lead) = (r.h.clone(), r.a.clone(), r.b.clone(), r.lead.clone());
        let mut capped = draft(&r.room, &a, &[&b]);
        capped.routing_state = RoutingState::Capped;
        capped.depth = 13;
        let seq = r.writer.append_message(&capped, &[]).await.unwrap().seq;
        let before = r.rows_of(seq).await;

        // A flag that does not fit the state, and a recipient that is not a
        // member, change nothing.
        assert!(is_conflict(
            r.writer
                .release_capped(&r.room.id, seq, RoutingState::Addressed, &[], true)
                .await
        ));
        assert!(is_not_found(
            r.writer
                .release_capped(
                    &r.room.id,
                    seq,
                    RoutingState::Addressed,
                    &[b.id.clone(), MemberId::from("stranger")],
                    false
                )
                .await
        ));
        assert_eq!(r.rows_of(seq).await, before);

        let (message, event) = r
            .writer
            .release_capped(
                &r.room.id,
                seq,
                RoutingState::Addressed,
                std::slice::from_ref(&b.id),
                false,
            )
            .await
            .unwrap();
        assert_eq!(
            (message.depth, message.routing_state),
            (0, RoutingState::Addressed)
        );
        assert_eq!(r.message(seq).await, message);
        // M5: the room event `Continued` is in the same transaction.
        assert_eq!(event.kind, RoomEventKind::Continued { seq });
        assert_eq!(
            r.store.room_events(&r.room.id, None, 1).await.unwrap(),
            vec![event]
        );
        let deliveries = r.store.deliveries(&r.room.id, seq).await.unwrap();
        assert_eq!(deliveries.len(), 1);
        assert_eq!(
            (
                &deliveries[0].recipient,
                deliveries[0].state,
                deliveries[0].needs_routing
            ),
            (&b.id, DeliveryState::Pending, false)
        );
        // A second Continue: the message is not capped now.
        assert!(is_conflict(
            r.writer
                .release_capped(&r.room.id, seq, RoutingState::Addressed, &[], false)
                .await
        ));
        assert!(is_not_found(
            r.writer
                .release_capped(&r.room.id, 99, RoutingState::Addressed, &[], false)
                .await
        ));

        // Rule 4 after a Continue: the delivery of the moderator needs routing.
        let mut capped = draft(&r.room, &h, &[]);
        capped.routing_state = RoutingState::Capped;
        let seq = r.writer.append_message(&capped, &[]).await.unwrap().seq;
        r.writer
            .release_capped(
                &r.room.id,
                seq,
                RoutingState::NeedsRouting,
                std::slice::from_ref(&lead.id),
                true,
            )
            .await
            .unwrap();
        assert!(r.store.deliveries(&r.room.id, seq).await.unwrap()[0].needs_routing);

        // A state that is not of rules 2 to 5, and a removed recipient, change
        // nothing.
        let mut capped = draft(&r.room, &h, &[]);
        capped.routing_state = RoutingState::Capped;
        let seq = r.writer.append_message(&capped, &[]).await.unwrap().seq;
        let before = r.rows_of(seq).await;
        for state in [
            RoutingState::Capped,
            RoutingState::Routed,
            RoutingState::Answered,
            RoutingState::Dismissed,
        ] {
            assert!(
                is_conflict(
                    r.writer
                        .release_capped(&r.room.id, seq, state, &[], false)
                        .await
                ),
                "{state}"
            );
        }
        r.writer.remove_member(&b.id, 5).await.unwrap();
        assert!(is_conflict(
            r.writer
                .release_capped(
                    &r.room.id,
                    seq,
                    RoutingState::Addressed,
                    std::slice::from_ref(&b.id),
                    false
                )
                .await
        ));
        assert_eq!(r.rows_of(seq).await, before);
    }

    #[tokio::test]
    async fn set_routing_state_changes_only_a_message_in_the_from_state() {
        let mut r = m2_room().await;
        let h = r.h.clone();
        let seq = r.post(&h, RoutingState::NeedsRouting, &[]).await;
        let (from, to) = (RoutingState::NeedsRouting, RoutingState::NeedsHuman);
        assert!(
            r.writer
                .set_routing_state(&r.room.id, seq, from, to)
                .await
                .unwrap()
        );
        assert_eq!(r.message(seq).await.routing_state, to);
        assert!(
            !r.writer
                .set_routing_state(&r.room.id, seq, from, to)
                .await
                .unwrap()
        );
        assert_eq!(r.message(seq).await.routing_state, to);
        assert!(is_not_found(
            r.writer.set_routing_state(&r.room.id, 99, from, to).await
        ));
    }

    /// M5 (`docs/design-m5.md`, section 8.2): `add_moderator_turn` adds 1
    /// to `moderator_turns` and returns the count. It does not change
    /// `turns_used`: the caller adds the turn there too.
    #[tokio::test]
    async fn add_moderator_turn_adds_1_and_returns_the_count() {
        let mut r = m2_room().await;
        let id = r.room.id.clone();
        assert_eq!(r.room_row().await.moderator_turns, 0);
        assert_eq!(r.writer.add_moderator_turn(&id).await.unwrap(), 1);
        assert_eq!(r.writer.add_moderator_turn(&id).await.unwrap(), 2);
        let room = r.room_row().await;
        assert_eq!((room.moderator_turns, room.turns_used), (2, 0));
        assert!(is_not_found(
            r.writer.add_moderator_turn(&RoomId::from("none")).await
        ));
    }

    /// M5: `create_room` writes the M5 fields of the rows that it gets, and
    /// the M5 writes with nothing to change write nothing.
    #[tokio::test]
    async fn create_room_writes_the_m5_fields_and_the_m5_stubs_change_nothing() {
        let (_dir, store, mut writer) = open().await;
        let mut alpha = room("alpha");
        alpha.moderator_turns = 3;
        let mut a = agent(&alpha, "a");
        a.roster_at = 2;
        a.replace_count = 4;
        writer
            .create_room(&alpha, &[human(&alpha), a.clone()])
            .await
            .unwrap();
        assert_eq!(
            store
                .room(&alpha.id)
                .await
                .unwrap()
                .unwrap()
                .moderator_turns,
            3
        );
        // Issue 1.3 (`docs/design-m5.md`, section 8.2): `roster_at` of a
        // first member is the roster revision of the new room.
        let row = store.member(&a.id).await.unwrap().unwrap();
        assert_eq!((row.roster_at, row.replace_count), (alpha.roster_rev, 4));

        let decision = RoutingDecision {
            room_id: alpha.id.clone(),
            seq: 1,
            decided_by: a.id.clone(),
            action: DecisionAction::Allow,
            to: Vec::new(),
            note: None,
            decided_at: 1,
            notice_seq: None,
        };
        // Issue 2.1: `decide_gate` of a message that does not exist, and
        // `escalate` of a message that does not wait, write nothing.
        assert!(matches!(
            writer
                .decide_gate(&decision, &[], None, RoutingState::Routed)
                .await,
            Err(StoreError::NotFound(_))
        ));
        // Issue 3.1: `set_moderator` of a member that is not a moderator
        // writes nothing.
        assert!(matches!(
            writer
                .set_moderator(&alpha.id, &a, false, &RoomEventKind::GateNotice)
                .await,
            Err(StoreError::Conflict(_))
        ));
        assert_eq!(
            writer.escalate(&alpha.id, &[1]).await.unwrap(),
            Vec::<RoomEvent>::new()
        );
        assert_eq!(store.room(&alpha.id).await.unwrap().unwrap(), alpha);
        assert_eq!(store.member(&a.id).await.unwrap().unwrap(), row);
        assert!(
            store
                .room_events(&alpha.id, None, 10)
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn the_room_setters_write_their_column_and_know_an_unknown_room() {
        let mut r = m2_room().await;
        let (h, a) = (r.h.clone(), r.a.clone());
        let id = r.room.id.clone();
        let none = RoomId::from("none");

        // update_room: a brief adds 1 to brief_rev; settings alone do not.
        let settings = RoomSettings {
            depth_cap: 4,
            ..RoomSettings::default()
        };
        let room = r
            .writer
            .update_room(&id, Some("new brief"), None)
            .await
            .unwrap();
        assert_eq!((room.brief.as_str(), room.brief_rev), ("new brief", 1));
        assert_eq!(room.settings, RoomSettings::default());
        let room = r
            .writer
            .update_room(&id, None, Some(&settings))
            .await
            .unwrap();
        assert_eq!((room.brief.as_str(), room.brief_rev), ("new brief", 1));
        assert_eq!(room.settings, settings);
        assert_eq!(r.room_row().await, room);
        assert!(is_not_found(
            r.writer.update_room(&none, Some("b"), None).await
        ));

        r.writer.set_quiet(&id, true).await.unwrap();
        assert!(r.room_row().await.quiet);
        assert!(is_not_found(r.writer.set_quiet(&none, true).await));

        // set_read_seq moves forward only, and not past the last message.
        for _ in 0..3 {
            send(&mut r.writer, &r.room, &h, &[&a]).await;
        }
        r.writer.set_read_seq(&id, 2).await.unwrap();
        assert_eq!(r.room_row().await.read_seq, 2);
        r.writer.set_read_seq(&id, 1).await.unwrap();
        assert_eq!(r.room_row().await.read_seq, 2);
        r.writer.set_read_seq(&id, 50).await.unwrap();
        assert_eq!(r.room_row().await.read_seq, 3);
        assert!(is_not_found(r.writer.set_read_seq(&none, 1).await));

        r.writer.set_close_proposal(&id, Some(3)).await.unwrap();
        assert_eq!(r.room_row().await.close_proposal, Some(3));
        assert!(is_not_found(
            r.writer.set_close_proposal(&id, Some(9)).await
        ));
        assert_eq!(r.room_row().await.close_proposal, Some(3));
        r.writer.set_close_proposal(&id, None).await.unwrap();
        assert_eq!(r.room_row().await.close_proposal, None);
        assert!(is_not_found(r.writer.set_close_proposal(&none, None).await));

        assert_eq!(r.writer.add_turn_used(&id).await.unwrap(), 1);
        assert_eq!(r.writer.add_turn_used(&id).await.unwrap(), 2);
        assert!(is_not_found(r.writer.add_turn_used(&none).await));

        // set_room_state writes a reason only for `paused`.
        let paused = r
            .writer
            .set_room_state(&id, RoomState::Paused, Some(PauseReason::TurnBudget))
            .await
            .unwrap();
        assert_eq!(paused.pause_reason, Some(PauseReason::TurnBudget));
        let running = r
            .writer
            .set_room_state(&id, RoomState::Running, Some(PauseReason::Human))
            .await
            .unwrap();
        assert_eq!(running.pause_reason, None);
        assert!(is_not_found(
            r.writer
                .set_room_state(&none, RoomState::Running, None)
                .await
        ));
    }

    #[tokio::test]
    async fn set_seen_writes_the_revisions_of_the_member() {
        let mut r = m2_room().await;
        let seen = ContextRevs {
            roster: 3,
            brief: 2,
            prompt: 0,
        };
        r.writer.set_seen(&r.a.id, &seen).await.unwrap();
        assert_eq!(r.store.member(&r.a.id).await.unwrap().unwrap().seen, seen);
        assert!(is_not_found(
            r.writer.set_seen(&MemberId::from("none"), &seen).await
        ));
    }

    #[tokio::test]
    async fn add_member_sets_joined_seq_seen_and_roster_rev() {
        let mut r = m2_room().await;
        let (h, a) = (r.h.clone(), r.a.clone());
        send(&mut r.writer, &r.room, &h, &[&a]).await;
        r.writer
            .update_room(&r.room.id, Some("brief 2"), None)
            .await
            .unwrap();
        let mut late = agent(&r.room, "late");
        late.catch_up = crate::model::CatchUp {
            kind: crate::model::CatchUpKind::LastMessages,
            count: 5,
        };

        let room = r.writer.add_member(&late).await.unwrap();
        assert_eq!((room.roster_rev, room.next_seq), (1, 2));
        assert_eq!(r.room_row().await, room);
        let stored = r.store.member(&late.id).await.unwrap().unwrap();
        assert_eq!(stored.joined_seq, 2);
        assert_eq!(
            stored.seen,
            ContextRevs {
                roster: 1,
                brief: 1,
                prompt: 0,
            }
        );
        assert_eq!(stored.catch_up, late.catch_up);
        // M5 (`docs/design-m5.md`, section 12.3): the join sets `roster_at`.
        assert_eq!(stored.roster_at, room.roster_rev);
        assert_eq!(
            Member {
                joined_seq: late.joined_seq,
                seen: late.seen,
                roster_at: late.roster_at,
                ..stored
            },
            late
        );
    }

    #[tokio::test]
    async fn add_member_refuses_a_taken_name_a_second_moderator_and_an_unknown_room() {
        let mut r = m2_room().await;
        r.writer.remove_member(&r.a.id, 5).await.unwrap();
        let room = r.room_row().await;

        // The name of a removed member stays taken.
        assert!(is_conflict(
            r.writer.add_member(&agent(&r.room, "impl")).await
        ));
        let mut second = agent(&r.room, "second-lead");
        second.is_moderator = true;
        assert!(is_conflict(r.writer.add_member(&second).await));
        let mut same_id = agent(&r.room, "other");
        same_id.id = r.b.id.clone();
        assert!(is_conflict(r.writer.add_member(&same_id).await));
        let mut lost = agent(&r.room, "lost");
        lost.room_id = RoomId::from("none");
        assert!(is_not_found(r.writer.add_member(&lost).await));
        assert_eq!(r.room_row().await, room);
        assert_eq!(r.store.members(&r.room.id).await.unwrap().len(), 4);

        // After the moderator leaves, a new moderator can join.
        r.writer.remove_member(&r.lead.id, 6).await.unwrap();
        r.writer.add_member(&second).await.unwrap();
    }

    #[tokio::test]
    async fn append_room_event_takes_the_last_seq_and_round_trips() {
        let mut r = m2_room().await;
        let (h, a) = (r.h.clone(), r.a.clone());
        let id = r.room.id.clone();
        let first = r
            .writer
            .append_room_event(&id, &RoomEventKind::Resumed, 10)
            .await
            .unwrap();
        assert_eq!((first.at_seq, first.created_at), (0, 10));
        send(&mut r.writer, &r.room, &h, &[&a]).await;
        send(&mut r.writer, &r.room, &h, &[&a]).await;
        let kind = RoomEventKind::DepthCapped {
            seq: 2,
            depth: 13,
            cap: 12,
        };
        let second = r.writer.append_room_event(&id, &kind, 20).await.unwrap();
        assert_eq!(second.at_seq, 2);
        assert!(second.id > first.id);
        assert_eq!(
            r.store.room_events(&id, None, 10).await.unwrap(),
            vec![first, second]
        );
        assert!(is_not_found(
            r.writer
                .append_room_event(&RoomId::from("none"), &kind, 30)
                .await
        ));
    }

    // It writes a room event with SQL, so it lives in the one file that may
    // write the hub tables (`tests/architecture.rs`).
    #[tokio::test]
    async fn a_room_event_with_a_type_that_is_not_known_is_corrupt() {
        let (_dir, store, mut writer) = open().await;
        let alpha = room("alpha");
        writer.create_room(&alpha, &[]).await.unwrap();
        sqlx::query(
            "INSERT INTO room_events (room_id, at_seq, type, payload_json, created_at) \
             VALUES (?, 0, 'compacted', '{}', 0)",
        )
        .bind(alpha.id.as_str())
        .execute(&store.writer)
        .await
        .unwrap();
        let error = store.room_events(&alpha.id, None, 10).await.unwrap_err();
        assert!(matches!(error, StoreError::Corrupt(_)), "{error:?}");
    }
}

/// The tests of the M3 writes (`docs/design-m3.md`, sections 4.2, 8.3, 8.5,
/// 9.2 and 11.4).
#[cfg(test)]
mod m3_tests {
    use super::super::Store;
    use super::testing::{agent, human, open, room};
    use super::*;
    use crate::model::{
        AgentSettings, CompactionCause, ContextPolicy, ContextTrigger, Effort, PermissionPreset,
        SessionId,
    };

    /// A room with a human and the agents `a` and `b`.
    async fn setup() -> (
        tempfile::TempDir,
        Store,
        HubWriter,
        Room,
        Member,
        Member,
        Member,
    ) {
        let (dir, store, mut writer) = open().await;
        let alpha = room("alpha");
        let (h, a, b) = (human(&alpha), agent(&alpha, "a"), agent(&alpha, "b"));
        writer
            .create_room(&alpha, &[h.clone(), a.clone(), b.clone()])
            .await
            .unwrap();
        (dir, store, writer, alpha, h, a, b)
    }

    fn settings_of(member: &Member) -> AgentSettings {
        AgentSettings {
            role: member.role.clone(),
            prompt: member.prompt.clone(),
            model: member.model.clone(),
            effort: member.effort,
            permission_preset: member
                .permission_preset
                .unwrap_or(PermissionPreset::FullAuto),
            context_policy: member.context_policy,
            compact_threshold: member.compact_threshold,
        }
    }

    #[tokio::test]
    async fn edit_member_writes_each_setting_and_the_revisions_of_the_you_block() {
        let (_dir, store, mut writer, alpha, _h, a, _b) = setup().await;
        let start = store.room(&alpha.id).await.unwrap().unwrap();

        // No role and no prompt change: no revision.
        let settings = AgentSettings {
            model: None,
            effort: Some(Effort::High),
            permission_preset: PermissionPreset::Ask,
            context_policy: ContextPolicy::Manual,
            compact_threshold: 60,
            ..settings_of(&a)
        };
        let (member, room) = writer.edit_member(&a.id, &settings).await.unwrap();
        assert_eq!(member.model, None);
        assert_eq!(member.effort, Some(Effort::High));
        assert_eq!(member.permission_preset, Some(PermissionPreset::Ask));
        assert_eq!(member.context_policy, ContextPolicy::Manual);
        assert_eq!(member.compact_threshold, 60);
        assert_eq!(member.prompt_rev, 0);
        assert_eq!(room.roster_rev, start.roster_rev);
        assert_eq!(store.member(&a.id).await.unwrap(), Some(member.clone()));

        assert_eq!(member.roster_at, a.roster_at);

        // A new prompt: prompt_rev + 1, and (M5, `docs/design-m5.md`,
        // section 12.3) roster_rev + 1 with `roster_at` at the new value.
        let prompt = AgentSettings {
            prompt: "a new prompt".to_owned(),
            ..settings.clone()
        };
        let (member, room) = writer.edit_member(&a.id, &prompt).await.unwrap();
        assert_eq!(member.prompt, "a new prompt");
        assert_eq!(member.prompt_rev, 1);
        assert_eq!(room.roster_rev, start.roster_rev + 1);
        assert_eq!(member.roster_at, room.roster_rev);

        // A new role and a new prompt: roster_rev + 1 and prompt_rev + 1.
        let role = AgentSettings {
            role: "a new role".to_owned(),
            prompt: "a third prompt".to_owned(),
            ..prompt
        };
        let (member, room) = writer.edit_member(&a.id, &role).await.unwrap();
        assert_eq!(member.role, "a new role");
        assert_eq!(member.prompt_rev, 2);
        assert_eq!(room.roster_rev, start.roster_rev + 2);
        assert_eq!(member.roster_at, room.roster_rev);
        assert_eq!(store.room(&alpha.id).await.unwrap(), Some(room.clone()));
        assert_eq!(store.member(&a.id).await.unwrap(), Some(member));
    }

    #[tokio::test]
    async fn edit_member_refuses_a_missing_removed_or_human_member_and_changes_nothing() {
        let (_dir, store, mut writer, alpha, h, a, b) = setup().await;
        writer.remove_member(&b.id, 5).await.unwrap();
        let before = store.room_snapshot(&alpha.id).await.unwrap();
        let settings = AgentSettings {
            role: "x".to_owned(),
            ..settings_of(&a)
        };
        assert!(matches!(
            writer.edit_member(&MemberId::from("none"), &settings).await,
            Err(StoreError::NotFound(_))
        ));
        for member in [&b, &h] {
            assert!(matches!(
                writer.edit_member(&member.id, &settings).await,
                Err(StoreError::Conflict(_))
            ));
        }
        assert_eq!(store.room_snapshot(&alpha.id).await.unwrap(), before);
    }

    #[tokio::test]
    async fn reset_seen_takes_the_smaller_value_of_each_part_and_never_raises_one() {
        let (_dir, store, mut writer, _alpha, _h, a, _b) = setup().await;
        let seen = ContextRevs {
            roster: 5,
            brief: 5,
            prompt: 5,
        };
        writer.set_seen(&a.id, &seen).await.unwrap();
        let card = ContextRevs {
            roster: 3,
            brief: 7,
            prompt: 5,
        };
        writer.reset_seen(&a.id, &card).await.unwrap();
        let lower = ContextRevs {
            roster: 3,
            brief: 5,
            prompt: 5,
        };
        assert_eq!(store.member(&a.id).await.unwrap().unwrap().seen, lower);
        let higher = ContextRevs {
            roster: 9,
            brief: 9,
            prompt: 9,
        };
        writer.reset_seen(&a.id, &higher).await.unwrap();
        assert_eq!(store.member(&a.id).await.unwrap().unwrap().seen, lower);
        assert!(matches!(
            writer.reset_seen(&MemberId::from("none"), &card).await,
            Err(StoreError::NotFound(_))
        ));
    }

    fn compacted(member: &Member, before: u64) -> RoomEventKind {
        RoomEventKind::Compacted {
            member: member.id.clone(),
            cause: CompactionCause::Requested,
            trigger: Some(ContextTrigger::Threshold),
            before_tokens: Some(before),
            after_tokens: None,
        }
    }

    #[tokio::test]
    async fn measure_compaction_writes_only_the_newest_open_event_of_the_member() {
        let (_dir, store, mut writer, alpha, _h, a, b) = setup().await;
        assert_eq!(writer.measure_compaction(&a.id, 10).await.unwrap(), None);
        let older = writer
            .append_room_event(&alpha.id, &compacted(&a, 100), 1)
            .await
            .unwrap();
        let newer = writer
            .append_room_event(&alpha.id, &compacted(&a, 200), 2)
            .await
            .unwrap();
        let other = writer
            .append_room_event(&alpha.id, &compacted(&b, 300), 3)
            .await
            .unwrap();
        writer
            .append_room_event(&alpha.id, &RoomEventKind::Resumed, 4)
            .await
            .unwrap();

        let measured = writer.measure_compaction(&a.id, 20).await.unwrap().unwrap();
        let mut expected = newer.clone();
        if let RoomEventKind::Compacted { after_tokens, .. } = &mut expected.kind {
            *after_tokens = Some(20);
        }
        assert_eq!(measured, expected);
        // The newest event has a value: no older event gets a later one.
        assert_eq!(writer.measure_compaction(&a.id, 30).await.unwrap(), None);
        let events = store.room_events(&alpha.id, None, 10).await.unwrap();
        let find = |id: i64| events.iter().find(|event| event.id == id).unwrap().clone();
        assert_eq!(find(newer.id), expected);
        assert_eq!(find(older.id), older);
        assert_eq!(find(other.id), other);
        assert!(matches!(
            writer.measure_compaction(&MemberId::from("none"), 1).await,
            Err(StoreError::NotFound(_))
        ));
        assert_eq!(
            compacted(&a, 0).type_str(),
            "compacted",
            "the type that measure_compaction reads"
        );
    }

    #[tokio::test]
    async fn last_compacted_uses_the_room_index() {
        let (_dir, store, _writer) = open().await;
        let plan: Vec<String> = sqlx::query(sqlx::AssertSqlSafe(format!(
            "EXPLAIN QUERY PLAN {LAST_COMPACTED}"
        )))
        .bind("room")
        .bind("compacted")
        .bind("member")
        .fetch_all(&store.writer)
        .await
        .unwrap()
        .iter()
        .map(|row| rows::get_text(row, "detail").unwrap())
        .collect();
        let text = plan.join("\n");
        assert!(
            plan.iter().any(|step| step.contains("room_events_by_room")),
            "{text}"
        );
        assert!(!plan.iter().any(|step| step.starts_with("SCAN")), "{text}");
    }

    /// Issue 3.1 (review of PR #413, P2-3): the undecided queries of
    /// section 13.8 and of `set_moderator` read the partial index
    /// `messages_undecided`, and scan no table. The claim of each moderator
    /// runs [`UNDECIDED_OF_HUMAN`].
    #[tokio::test]
    async fn the_undecided_queries_of_the_moderator_use_their_index() {
        let (_dir, store, _writer) = open().await;
        for query in [UNDECIDED_OF_HUMAN, UNDECIDED_OF_AGENTS] {
            let plan: Vec<String> =
                sqlx::query(sqlx::AssertSqlSafe(format!("EXPLAIN QUERY PLAN {query}")))
                    .bind("room")
                    .fetch_all(&store.writer)
                    .await
                    .unwrap()
                    .iter()
                    .map(|row| rows::get_text(row, "detail").unwrap())
                    .collect();
            let text = plan.join("\n");
            assert!(
                plan.iter()
                    .any(|step| step.starts_with("SEARCH m USING INDEX messages_undecided")),
                "{text}"
            );
            assert!(!plan.iter().any(|step| step.starts_with("SCAN")), "{text}");
        }
    }

    #[tokio::test]
    async fn add_member_refuses_a_second_active_adopter_of_one_session() {
        let (_dir, store, mut writer, alpha, _h, _a, _b) = setup().await;
        let beta = room("beta");
        writer.create_room(&beta, &[human(&beta)]).await.unwrap();
        let mut first = agent(&alpha, "first");
        first.adopt_session = Some(SessionId::from("vendor"));
        writer.add_member(&first).await.unwrap();
        let mut second = agent(&beta, "second");
        second.adopt_session = Some(SessionId::from("vendor"));
        let before = store.room(&beta.id).await.unwrap();
        assert!(matches!(
            writer.add_member(&second).await,
            Err(StoreError::Conflict(_))
        ));
        assert_eq!(store.room(&beta.id).await.unwrap(), before);
        // A removed adopter does not hold the session.
        writer.remove_member(&first.id, 5).await.unwrap();
        writer.add_member(&second).await.unwrap();
        assert_eq!(
            store
                .member(&second.id)
                .await
                .unwrap()
                .unwrap()
                .adopt_session,
            Some(SessionId::from("vendor"))
        );
    }
}

#[cfg(test)]
mod m4_tests {
    //! The M4 writes (`docs/design-m4.md`, sections 4.2, 7.4 and 8.3): the
    //! urgent claim and the delete of a closed room.

    use std::collections::BTreeMap;

    use super::super::Store;
    use super::testing::{agent, draft, human, open, room, send};
    use super::*;
    use crate::model::{
        EndReason, NewApproval, PermissionId, Route, SessionId, SessionOrigin, TurnEventKind,
        TurnTrigger,
    };
    use crate::store::NewTurn;

    /// Appends an urgent message from `from` to `to` with this body.
    async fn send_urgent(
        writer: &mut HubWriter,
        room: &Room,
        from: &Member,
        to: &[&Member],
        body: String,
    ) -> Seq {
        let recipients: Vec<MemberId> = to.iter().map(|member| member.id.clone()).collect();
        let message = NewMessage {
            urgent: true,
            body,
            ..draft(room, from, to)
        };
        writer
            .append_message(&message, &recipients)
            .await
            .unwrap()
            .seq
    }

    fn seqs(claimed: &[(Delivery, Message)]) -> Vec<Seq> {
        claimed.iter().map(|(delivery, _)| delivery.seq).collect()
    }

    #[tokio::test]
    async fn the_urgent_claim_takes_only_urgent_pending_deliveries_in_seq_order() {
        let (_dir, store, mut writer) = open().await;
        let alpha = room("alpha");
        let (h, a) = (human(&alpha), agent(&alpha, "a"));
        writer
            .create_room(&alpha, &[h.clone(), a.clone()])
            .await
            .unwrap();
        let normal = send(&mut writer, &alpha, &h, &[&a]).await;
        let first = send_urgent(&mut writer, &alpha, &h, &[&a], "one".into()).await;
        send(&mut writer, &alpha, &h, &[&a]).await;
        let second = send_urgent(&mut writer, &alpha, &h, &[&a], "two".into()).await;

        let input = InputId::from("steer-1");
        let claimed = writer.claim_urgent_deliveries(&a.id, &input).await.unwrap();
        assert_eq!(seqs(&claimed), [first, second]);
        for (delivery, message) in &claimed {
            assert_eq!(delivery.state, DeliveryState::InTurn);
            assert_eq!(delivery.input_id.as_ref(), Some(&input));
            assert!(message.urgent);
        }
        // The normal deliveries stay `pending` for the next turn.
        let pending = store.pending_counts(&alpha.id).await.unwrap();
        assert_eq!(pending, [(a.id.clone(), 2)]);
        // A second urgent claim finds nothing; the normal claim takes the rest.
        assert!(
            writer
                .claim_urgent_deliveries(&a.id, &InputId::from("steer-2"))
                .await
                .unwrap()
                .is_empty()
        );
        let rest = writer
            .claim_deliveries(&a.id, &InputId::from("turn-1"))
            .await
            .unwrap();
        assert_eq!(seqs(&rest)[0], normal);
        assert_eq!(rest.len(), 2);
    }

    #[tokio::test]
    async fn the_urgent_claim_keeps_the_size_limit_and_counts_only_urgent_bodies() {
        let (_dir, _store, mut writer) = open().await;
        let alpha = room("alpha");
        let (h, a) = (human(&alpha), agent(&alpha, "a"));
        writer
            .create_room(&alpha, &[h.clone(), a.clone()])
            .await
            .unwrap();
        // A large normal body before the urgent ones does not count.
        let mut normal = draft(&alpha, &h, &[&a]);
        normal.body = "n".repeat(MAX_TURN_INPUT_BYTES);
        writer
            .append_message(&normal, std::slice::from_ref(&a.id))
            .await
            .unwrap();
        let half = MAX_TURN_INPUT_BYTES / 2;
        let one = send_urgent(&mut writer, &alpha, &h, &[&a], "u".repeat(half)).await;
        let two = send_urgent(&mut writer, &alpha, &h, &[&a], "u".repeat(half)).await;
        let three = send_urgent(&mut writer, &alpha, &h, &[&a], "u".into()).await;
        let claimed = writer
            .claim_urgent_deliveries(&a.id, &InputId::from("steer-1"))
            .await
            .unwrap();
        // At the limit: the first two; one byte over: the third waits.
        assert_eq!(seqs(&claimed), [one, two]);
        let claimed = writer
            .claim_urgent_deliveries(&a.id, &InputId::from("steer-2"))
            .await
            .unwrap();
        assert_eq!(seqs(&claimed), [three]);
    }

    #[tokio::test]
    async fn the_urgent_claim_gives_nothing_in_a_paused_room_or_to_a_removed_member() {
        let (_dir, _store, mut writer) = open().await;
        let alpha = room("alpha");
        let (h, a, b) = (human(&alpha), agent(&alpha, "a"), agent(&alpha, "b"));
        writer
            .create_room(&alpha, &[h.clone(), a.clone(), b.clone()])
            .await
            .unwrap();
        send_urgent(&mut writer, &alpha, &h, &[&a, &b], "now".into()).await;
        writer
            .set_room_state(&alpha.id, RoomState::Paused, Some(PauseReason::Human))
            .await
            .unwrap();
        let input = InputId::from("steer-1");
        assert!(
            writer
                .claim_urgent_deliveries(&a.id, &input)
                .await
                .unwrap()
                .is_empty()
        );
        writer
            .set_room_state(&alpha.id, RoomState::Running, None)
            .await
            .unwrap();
        writer.remove_member(&b.id, 5).await.unwrap();
        assert!(
            writer
                .claim_urgent_deliveries(&b.id, &input)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            writer
                .claim_urgent_deliveries(&a.id, &input)
                .await
                .unwrap()
                .len(),
            1
        );
        let unknown = writer
            .claim_urgent_deliveries(&MemberId::from("nobody"), &input)
            .await
            .unwrap_err();
        assert!(matches!(unknown, StoreError::NotFound(_)), "{unknown:?}");
    }

    // ----- delete_room -----

    /// The tables that hold no row of a room. Each other table must be in
    /// [`count_query`], so that a new table fails the test until
    /// `delete_room` handles it. The test does not see a new column that
    /// points to a room or a member in a table of this list; add such a
    /// table to `count_query`, not here.
    // `trusted_repos` (issue #370): a record of a repository, not of a room.
    const NOT_OF_A_ROOM: &[&str] = &["_sqlx_migrations", "app_meta", "templates", "trusted_repos"];

    /// The count of the rows of one table that belong to a room, by the
    /// room ID (`?1`), the JSON list of its member IDs (`?2`) and the JSON
    /// list of its turn IDs (`?3`). Each query names each parameter, so
    /// that one bind list fits each one.
    fn count_query(table: &str) -> Option<&'static str> {
        Some(match table {
            "rooms" => "SELECT count(*) FROM rooms WHERE id = ?1 AND ?2 = ?2 AND ?3 = ?3",
            "members" => {
                "SELECT count(*) FROM members \
                 WHERE (room_id = ?1 OR id IN (SELECT value FROM json_each(?2))) AND ?3 = ?3"
            }
            "messages" => {
                "SELECT count(*) FROM messages WHERE room_id = ?1 AND ?2 = ?2 AND ?3 = ?3"
            }
            "deliveries" => {
                "SELECT count(*) FROM deliveries \
                 WHERE (room_id = ?1 OR recipient IN (SELECT value FROM json_each(?2))) \
                 AND ?3 = ?3"
            }
            "routing_decisions" => {
                "SELECT count(*) FROM routing_decisions WHERE room_id = ?1 AND ?2 = ?2 AND ?3 = ?3"
            }
            "room_events" => {
                "SELECT count(*) FROM room_events WHERE room_id = ?1 AND ?2 = ?2 AND ?3 = ?3"
            }
            "sessions" => {
                "SELECT count(*) FROM sessions \
                 WHERE member_id IN (SELECT value FROM json_each(?2)) AND ?1 = ?1 AND ?3 = ?3"
            }
            "turns" => {
                "SELECT count(*) FROM turns \
                 WHERE member_id IN (SELECT value FROM json_each(?2)) AND ?1 = ?1 AND ?3 = ?3"
            }
            "turn_events" => {
                "SELECT count(*) FROM turn_events \
                 WHERE turn_id IN (SELECT value FROM json_each(?3)) AND ?1 = ?1 AND ?2 = ?2"
            }
            "approvals" => {
                "SELECT count(*) FROM approvals \
                 WHERE (room_id = ?1 OR member_id IN (SELECT value FROM json_each(?2))) \
                 AND ?3 = ?3"
            }
            "child_processes" => {
                "SELECT count(*) FROM child_processes \
                 WHERE owner IN (SELECT value FROM json_each(?2)) AND ?1 = ?1 AND ?3 = ?3"
            }
            _ => return None,
        })
    }

    /// The rows of a room and its members.
    struct Seeded {
        room: Room,
        members: Vec<MemberId>,
        turns: Vec<TurnId>,
        /// The `child_processes` row with no end time.
        open_child: String,
        worktree: String,
    }

    /// The count of the rows of the room in each table of the database.
    async fn counts(store: &Store, seeded: &Seeded) -> BTreeMap<String, i64> {
        let tables: Vec<String> = sqlx::query_scalar(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' \
             ORDER BY name",
        )
        .fetch_all(&store.writer)
        .await
        .unwrap();
        let members = serde_json::to_string(&seeded.members).unwrap();
        let turns = serde_json::to_string(&seeded.turns).unwrap();
        let mut counts = BTreeMap::new();
        for table in tables {
            if NOT_OF_A_ROOM.contains(&table.as_str()) {
                continue;
            }
            let query = count_query(&table)
                .unwrap_or_else(|| panic!("the table {table} is new: make delete_room delete its rows of the room, then add it here"));
            let count: i64 = sqlx::query_scalar(query)
                .bind(seeded.room.id.as_str())
                .bind(&members)
                .bind(&turns)
                .fetch_one(&store.writer)
                .await
                .unwrap();
            counts.insert(table, count);
        }
        counts
    }

    /// A room with a row in each table: a human, an agent with a worktree,
    /// a removed agent, messages with deliveries (one `in_turn`), a reply
    /// decision, a room event, sessions, turns, turn events, an open
    /// request and an "Always allow" rule, and two `child_processes` rows
    /// (one ended, one open).
    async fn seed(store: &Store, writer: &mut HubWriter, name: &str) -> Seeded {
        let mut row = room(name);
        let h = human(&row);
        let mut a = agent(&row, "a");
        let worktree = format!("/work/{name}/a");
        a.worktree_path = Some(worktree.clone());
        a.branch = Some(format!("{name}/a"));
        let b = agent(&row, "b");
        writer
            .create_room(&row, &[a.clone(), b.clone(), h.clone()])
            .await
            .unwrap();
        send(writer, &row, &h, &[&a, &b]).await;
        // An undecided message, and the reply of the human that decides it.
        let mut asks = draft(&row, &a, &[]);
        asks.routing_state = RoutingState::NeedsHuman;
        let asked = writer.append_message(&asks, &[]).await.unwrap().seq;
        let reply = NewMessage {
            reply_to: Some(asked),
            ..draft(&row, &h, &[&a])
        };
        let decision = RoutingDecision {
            room_id: row.id.clone(),
            seq: asked,
            decided_by: h.id.clone(),
            action: DecisionAction::Reply,
            to: Vec::new(),
            note: None,
            decided_at: 3,
            notice_seq: None,
        };
        writer
            .append_reply(&reply, std::slice::from_ref(&a.id), &decision)
            .await
            .unwrap();
        send_urgent(writer, &row, &h, &[&a], "now".into()).await;
        writer
            .claim_deliveries(&a.id, &InputId::from(format!("{name}-input")))
            .await
            .unwrap();
        writer
            .append_room_event(&row.id, &RoomEventKind::BriefChanged, 4)
            .await
            .unwrap();

        let supervisor = store.supervisor();
        let mut turns = Vec::new();
        for (member, vendor) in [(&a, "one"), (&b, "two")] {
            let session = supervisor
                .open_session(
                    &member.id,
                    &SessionId::from(format!("{name}-{vendor}")),
                    SessionOrigin::Started,
                    Route::Subscription,
                    0,
                )
                .await
                .unwrap();
            let turn = TurnId::from(format!("{name}-turn-{vendor}"));
            supervisor
                .begin_turn(&NewTurn {
                    id: turn.clone(),
                    member: member.id.clone(),
                    session,
                    trigger: TurnTrigger::Delivery,
                    input: "the input".into(),
                })
                .await
                .unwrap();
            supervisor
                .append_turn_event(
                    &turn,
                    0,
                    TurnEventKind::Text,
                    &serde_json::json!({"text": "x"}),
                )
                .await
                .unwrap();
            turns.push(turn);
        }
        for permission in ["p-1", "p-2"] {
            supervisor
                .open_approval(&NewApproval {
                    member_id: a.id.clone(),
                    room_id: row.id.clone(),
                    turn_id: Some(turns[0].clone()),
                    permission_id: PermissionId::from(permission),
                    tool: "Bash".into(),
                    input_json: "{}".into(),
                    match_key: "Bash:ls".into(),
                    note: None,
                })
                .await
                .unwrap();
        }
        let log = store.process_log();
        let ended = log.record_spawning(a.id.as_str(), "m-1").await.unwrap();
        log.record_ended(&ended, EndReason::Exited).await.unwrap();
        let open_child = log.record_spawning(b.id.as_str(), "m-2").await.unwrap();

        writer.remove_member(&b.id, 5).await.unwrap();
        row = writer
            .set_room_state(&row.id, RoomState::Closed, None)
            .await
            .unwrap();
        Seeded {
            room: row,
            members: vec![a.id, b.id, h.id],
            turns,
            open_child,
            worktree,
        }
    }

    #[tokio::test]
    async fn delete_room_deletes_each_row_of_the_room_and_keeps_the_other_room() {
        let (_dir, store, mut writer) = open().await;
        let alpha = seed(&store, &mut writer, "alpha").await;
        let beta = seed(&store, &mut writer, "beta").await;
        // A rule (`remember = 1`) of the agent `a` of alpha.
        let rule: String = sqlx::query_scalar(
            "UPDATE approvals SET state = 'allowed', remember = 1 \
             WHERE rowid = (SELECT min(rowid) FROM approvals WHERE room_id = ?) RETURNING id",
        )
        .bind(alpha.room.id.as_str())
        .fetch_one(&store.writer)
        .await
        .unwrap();
        assert!(!rule.is_empty());

        let before = counts(&store, &alpha).await;
        for (table, count) in &before {
            assert!(*count > 0, "the seed has no row in {table}");
        }
        let beta_before = counts(&store, &beta).await;

        let deleted = writer.delete_room(&alpha.room.id).await.unwrap();
        assert_eq!(deleted.members, alpha.members);
        assert_eq!(deleted.worktrees, std::slice::from_ref(&alpha.worktree));

        let after = counts(&store, &alpha).await;
        for (table, count) in &after {
            // The open `child_processes` row stays for the startup sweep.
            let expected = i64::from(table == "child_processes");
            assert_eq!(*count, expected, "rows of the deleted room in {table}");
        }
        let open: Vec<String> = sqlx::query_scalar(
            "SELECT id FROM child_processes WHERE ended_at IS NULL AND owner = ?",
        )
        .bind(alpha.members[1].as_str())
        .fetch_all(&store.writer)
        .await
        .unwrap();
        assert_eq!(open, std::slice::from_ref(&alpha.open_child));
        // The other room is unchanged.
        assert_eq!(counts(&store, &beta).await, beta_before);
        assert!(store.room(&beta.room.id).await.unwrap().is_some());
        assert!(store.room(&alpha.room.id).await.unwrap().is_none());
        // The database is consistent.
        let violations: Vec<(String,)> = sqlx::query_as("PRAGMA foreign_key_check")
            .fetch_all(&store.writer)
            .await
            .unwrap();
        assert!(violations.is_empty(), "{violations:?}");
    }

    #[tokio::test]
    async fn delete_room_refuses_a_room_that_is_not_closed_and_changes_nothing() {
        let (_dir, store, mut writer) = open().await;
        let alpha = seed(&store, &mut writer, "alpha").await;
        let before = counts(&store, &alpha).await;
        for state in [RoomState::Running, RoomState::Paused] {
            writer
                .set_room_state(&alpha.room.id, state, None)
                .await
                .unwrap();
            let error = writer.delete_room(&alpha.room.id).await.unwrap_err();
            assert!(matches!(error, StoreError::Conflict(_)), "{error:?}");
            assert_eq!(counts(&store, &alpha).await, before, "{state:?}");
        }
        let error = writer
            .delete_room(&RoomId::from("nowhere"))
            .await
            .unwrap_err();
        assert!(matches!(error, StoreError::NotFound(_)), "{error:?}");
    }

    /// A room whose message body, turn input, turn event and approval input
    /// hold `marker`. The room is closed.
    async fn room_with_marker(
        store: &Store,
        writer: &mut HubWriter,
        name: &str,
        marker: &str,
    ) -> Room {
        let row = room(name);
        let (h, a) = (human(&row), agent(&row, "a"));
        writer
            .create_room(&row, &[a.clone(), h.clone()])
            .await
            .unwrap();
        let body = NewMessage {
            body: marker.repeat(20),
            ..draft(&row, &h, &[&a])
        };
        writer
            .append_message(&body, std::slice::from_ref(&a.id))
            .await
            .unwrap();
        let supervisor = store.supervisor();
        let session = supervisor
            .open_session(
                &a.id,
                &SessionId::from(format!("{name}-vendor")),
                SessionOrigin::Started,
                Route::Subscription,
                0,
            )
            .await
            .unwrap();
        let turn = TurnId::from(format!("{name}-turn"));
        supervisor
            .begin_turn(&NewTurn {
                id: turn.clone(),
                member: a.id.clone(),
                session,
                trigger: TurnTrigger::Delivery,
                input: marker.to_owned(),
            })
            .await
            .unwrap();
        supervisor
            .append_turn_event(
                &turn,
                0,
                TurnEventKind::Text,
                &serde_json::json!({ "text": marker }),
            )
            .await
            .unwrap();
        supervisor
            .open_approval(&NewApproval {
                member_id: a.id.clone(),
                room_id: row.id.clone(),
                turn_id: Some(turn),
                permission_id: PermissionId::from("p-1"),
                tool: "Bash".into(),
                input_json: serde_json::json!({ "command": marker }).to_string(),
                match_key: "Bash:cat".into(),
                note: None,
            })
            .await
            .unwrap();
        writer
            .set_room_state(&row.id, RoomState::Closed, None)
            .await
            .unwrap()
    }

    /// True when the file holds `marker`. A missing file holds nothing.
    fn file_has(path: &std::path::Path, marker: &str) -> bool {
        std::fs::read(path).is_ok_and(|bytes| {
            bytes
                .windows(marker.len())
                .any(|window| window == marker.as_bytes())
        })
    }

    /// Design-m4 8.3: after a delete, the text of the room is in neither the
    /// database file nor the WAL file (`secure_delete` and the checkpoint
    /// of `delete_room`). The text of another room stays, so the search
    /// works.
    #[tokio::test]
    async fn delete_room_leaves_no_text_of_the_room_in_the_files() {
        let (dir, store, mut writer) = open().await;
        // The write connection, which runs `delete_room`, deletes securely.
        let secure: i64 = sqlx::query_scalar("PRAGMA secure_delete")
            .fetch_one(&store.writer)
            .await
            .unwrap();
        assert_eq!(secure, 1);

        let gone = "MARKER-of-the-deleted-room-5d1e";
        let kept = "MARKER-of-the-kept-room-9b72";
        let alpha = room_with_marker(&store, &mut writer, "alpha", gone).await;
        room_with_marker(&store, &mut writer, "beta", kept).await;
        let database = dir.path().join(super::super::DATABASE_FILE);
        let wal = dir
            .path()
            .join(format!("{}-wal", super::super::DATABASE_FILE));
        // Before the delete, the text is in the files.
        writer.checkpoint().await;
        assert!(file_has(&database, gone));

        writer.delete_room(&alpha.id).await.unwrap();
        assert!(
            !file_has(&database, gone),
            "the database file holds the text"
        );
        assert!(!file_has(&wal, gone), "the WAL file holds the text");
        assert!(file_has(&database, kept) || file_has(&wal, kept));
    }

    /// The delete is one transaction: a failed statement in it leaves each
    /// row (the crash case: SQLite rolls back an open transaction at the
    /// next open).
    #[tokio::test]
    async fn a_failed_delete_leaves_each_row() {
        let (_dir, store, mut writer) = open().await;
        let alpha = seed(&store, &mut writer, "alpha").await;
        let before = counts(&store, &alpha).await;
        // A trigger makes the last statement fail.
        sqlx::query(
            "CREATE TRIGGER keep_rooms BEFORE DELETE ON rooms \
             BEGIN SELECT RAISE(ABORT, 'kept'); END",
        )
        .execute(&store.writer)
        .await
        .unwrap();
        writer.delete_room(&alpha.room.id).await.unwrap_err();
        sqlx::query("DROP TRIGGER keep_rooms")
            .execute(&store.writer)
            .await
            .unwrap();
        assert_eq!(counts(&store, &alpha).await, before);
    }
}

#[cfg(test)]
mod m5_migration_tests {
    //! `docs/design-m5.md`, section 8.1: the M5 migration on a database of
    //! each earlier version. The test is in this file because only
    //! `store/hub.rs` writes the hub tables (`tests/architecture.rs`).

    use std::path::Path;

    use sqlx::SqlitePool;
    use sqlx::migrate::Migrator;
    use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};

    use super::super::{DATABASE_FILE, MIGRATOR, Store};
    use crate::model::{
        MemberId, PermissionPreset, RoomEventKind, RoomId, RoomSettings, RoutingState,
    };

    /// The version of the M5 migration.
    fn m5_version() -> i64 {
        MIGRATOR
            .iter()
            .find(|migration| migration.description == "m5 moderated")
            .map(|migration| migration.version)
            .unwrap()
    }

    /// Runs on the file each migration whose version `keep` accepts, for a
    /// database of an earlier version.
    async fn run_migrations(path: &Path, keep: impl Fn(i64) -> bool) {
        let options = SqliteConnectOptions::new()
            .filename(path)
            .journal_mode(SqliteJournalMode::Wal)
            .foreign_keys(true)
            .create_if_missing(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .unwrap();
        Migrator::with_migrations(
            MIGRATOR
                .iter()
                .filter(|migration| keep(migration.version))
                .cloned()
                .collect(),
        )
        .run(&pool)
        .await
        .unwrap();
        pool.close().await;
    }

    /// Each row of `table` as one text, with the columns `columns`, in a
    /// fixed order. `quote` keeps `NULL` apart from a text.
    async fn snapshot(pool: &SqlitePool, table: &str, columns: &[String]) -> Vec<String> {
        let row = columns
            .iter()
            .map(|column| format!("quote({column})"))
            .collect::<Vec<_>>()
            .join(" || '|' || ");
        // The table and the column names come from the schema, not from a
        // user.
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT {row} FROM {table} ORDER BY {}",
            columns.join(", ")
        )))
        .fetch_all(pool)
        .await
        .unwrap()
    }

    async fn column_list(pool: &SqlitePool, table: &str) -> Vec<String> {
        sqlx::query_scalar("SELECT name FROM pragma_table_info(?) ORDER BY cid")
            .bind(table)
            .fetch_all(pool)
            .await
            .unwrap()
    }

    /// The rows of an earlier database, with only the columns of the M1
    /// schema, so that each earlier version can hold them. Room `r` has two
    /// active agents (one is an M2 moderator with a worktree), a removed
    /// agent, the human, a message in each routing state that M1 can hold,
    /// and a delivery in each state. Room `empty` has only the human. Room
    /// `gone` has only a removed agent. Room `c` is closed, has an active
    /// agent, and has a message in each routing state of M2 (no table has a
    /// `CHECK`, so each earlier version can hold the texts).
    const EARLIER_ROWS: &[&str] = &[
        "INSERT INTO rooms (id, name, state, settings_json, next_seq, created_at) \
         VALUES ('r', 'room', 'running', '{\"depthCap\":4}', 6, 1)",
        "INSERT INTO rooms (id, name, state, settings_json, next_seq, created_at) \
         VALUES ('empty', 'no agent', 'running', '{}', 1, 1)",
        "INSERT INTO rooms (id, name, state, settings_json, next_seq, created_at) \
         VALUES ('gone', 'only a removed agent', 'closed', '{}', 3, 1)",
        "INSERT INTO members (id, room_id, name, kind, role, state, status_json, joined_seq) \
         VALUES ('h', 'r', 'human', 'human', '', 'idle', '{}', 0)",
        "INSERT INTO members (id, room_id, name, kind, role, provider, model, effort, prompt, \
         permission_preset, cwd, state, status_json, joined_seq) VALUES ('a', 'r', 'impl', \
         'agent', 'implementer', 'p', 'm-1', 'high', 'the prompt of impl', 'full_auto', '/repo', \
         'idle', '{}', 0)",
        "INSERT INTO members (id, room_id, name, kind, role, is_moderator, provider, prompt, \
         permission_preset, cwd, worktree_path, branch, state, status_json, joined_seq) \
         VALUES ('m', 'r', 'lead', 'agent', 'lead', 1, 'p', 'the prompt of lead', 'full_auto', \
         '/repo/.wt/lead', '/repo/.wt/lead', 'aichatrooms/lead', 'error', \
         '{\"error\":{\"kind\":\"other\",\"message\":\"x\"}}', 0)",
        "INSERT INTO members (id, room_id, name, kind, role, provider, permission_preset, \
         state, status_json, joined_seq, removed_at) VALUES ('x', 'r', 'old', 'agent', 'r', 'p', \
         'full_auto', 'stopped', '{}', 0, 9)",
        "INSERT INTO members (id, room_id, name, kind, role, state, status_json, joined_seq) \
         VALUES ('h2', 'empty', 'human', 'human', '', 'idle', '{}', 0)",
        "INSERT INTO members (id, room_id, name, kind, role, provider, permission_preset, \
         state, status_json, joined_seq, removed_at) VALUES ('y', 'gone', 'old', 'agent', 'r', \
         'p', 'ask', 'stopped', '{}', 0, 9)",
        "INSERT INTO messages (room_id, seq, from_member, to_json, kind, body, depth, \
         routing_state, created_at) VALUES ('r', 1, 'a', '[]', 'question', 'who?', 1, \
         'needs_routing', 2)",
        "INSERT INTO messages (room_id, seq, from_member, to_json, kind, body, depth, \
         routing_state, created_at) VALUES ('r', 2, 'a', '[\"m\"]', 'task', 'do it', 1, \
         'addressed', 3)",
        "INSERT INTO messages (room_id, seq, from_member, to_json, kind, body, depth, \
         routing_state, created_at) VALUES ('r', 3, 'h', '[\"a\"]', 'message', 'hi', 0, \
         'addressed', 4)",
        "INSERT INTO messages (room_id, seq, from_member, to_json, kind, body, depth, \
         routing_state, created_at) VALUES ('r', 4, 'a', '[]', 'fyi', 'note', 1, \
         'stored_only', 5)",
        "INSERT INTO messages (room_id, seq, from_member, to_json, kind, body, depth, \
         routing_state, created_at) VALUES ('r', 5, 'm', '[\"a\"]', 'result', 'ok', 2, \
         'addressed', 6)",
        "INSERT INTO deliveries (room_id, seq, recipient, state, needs_routing, attempts) \
         VALUES ('r', 1, 'm', 'in_turn', 1, 1)",
        "INSERT INTO deliveries (room_id, seq, recipient, state) VALUES ('r', 2, 'm', 'pending')",
        "INSERT INTO deliveries (room_id, seq, recipient, state) VALUES ('r', 3, 'a', 'done')",
        "INSERT INTO deliveries (room_id, seq, recipient, state, attempts) \
         VALUES ('r', 5, 'a', 'failed', 3)",
        "INSERT INTO sessions (id, member_id, vendor_session_id, origin, started_at) \
         VALUES ('s1', 'm', 'v1', 'started', 7)",
        "INSERT INTO rooms (id, name, state, settings_json, next_seq, created_at) \
         VALUES ('c', 'closed', 'closed', '{}', 6, 1)",
        "INSERT INTO members (id, room_id, name, kind, role, state, status_json, joined_seq) \
         VALUES ('hc', 'c', 'human', 'human', '', 'idle', '{}', 0)",
        "INSERT INTO members (id, room_id, name, kind, role, provider, permission_preset, \
         state, status_json, joined_seq) VALUES ('ca', 'c', 'worker', 'agent', 'r', 'p', 'ask', \
         'stopped', '{}', 0)",
        "INSERT INTO messages (room_id, seq, from_member, to_json, kind, body, depth, \
         routing_state, created_at) VALUES ('c', 1, 'ca', '[]', 'task', 'a', 1, 'routed', 2)",
        "INSERT INTO messages (room_id, seq, from_member, to_json, kind, body, depth, \
         routing_state, created_at) VALUES ('c', 2, 'ca', '[]', 'task', 'b', 1, 'dismissed', 3)",
        "INSERT INTO messages (room_id, seq, from_member, to_json, kind, body, depth, \
         routing_state, created_at) VALUES ('c', 3, 'ca', '[]', 'task', 'c', 1, 'needs_human', 4)",
        "INSERT INTO messages (room_id, seq, from_member, to_json, kind, body, depth, \
         routing_state, created_at) VALUES ('c', 4, 'ca', '[]', 'question', 'd', 1, 'answered', 5)",
        "INSERT INTO messages (room_id, seq, from_member, to_json, kind, body, depth, \
         routing_state, created_at) VALUES ('c', 5, 'ca', '[\"hc\"]', 'task', 'e', 9, 'capped', 6)",
    ];

    /// The decisions of room `c`, for each version that has the table
    /// `routing_decisions` (from the M2 migration on): one `route`, one
    /// `dismiss` and one `reply`.
    const DECISION_ROWS: &[&str] = &[
        "INSERT INTO routing_decisions (room_id, seq, decided_by, action, to_json, note, \
         decided_at) VALUES ('c', 1, 'hc', 'route', '[\"ca\"]', 'you own it', 3)",
        "INSERT INTO routing_decisions (room_id, seq, decided_by, action, to_json, note, \
         decided_at) VALUES ('c', 2, 'hc', 'dismiss', '[]', 'a duplicate', 4)",
        "INSERT INTO routing_decisions (room_id, seq, decided_by, action, to_json, note, \
         decided_at) VALUES ('c', 4, 'hc', 'reply', '[]', NULL, 6)",
    ];

    /// The version of the M2 migration, which makes `routing_decisions`.
    fn m2_version() -> i64 {
        MIGRATOR
            .iter()
            .find(|migration| migration.description == "m2 rooms")
            .map(|migration| migration.version)
            .unwrap()
    }

    /// The tables whose rows the M5 migration keeps, and the columns that it
    /// may change in each (`docs/design-m5.md`, section 8.1).
    const KEPT: &[(&str, &[&str])] = &[
        ("rooms", &["roster_rev"]),
        ("members", &[]),
        ("messages", &[]),
        ("deliveries", &[]),
        ("sessions", &[]),
        ("routing_decisions", &[]),
    ];

    /// `docs/design-m5.md`, section 8.1: a database of each earlier
    /// migration opens. The M5 migration keeps each `routing_state`, each
    /// delivery, each session and each member row, also the row of a
    /// moderator of an earlier version (its preset, its folder, its
    /// worktree and its session). It adds 1 to `roster_rev` of each room
    /// with an active agent, sets `roster_at` of each active agent to it,
    /// and writes one `gate_notice` after the last message of such a room.
    /// The earlier database stops the migrator after each earlier
    /// migration in turn. The rows are written there, then the migrations
    /// before M5 run, so that the test compares the rows just before and
    /// just after the M5 migration.
    #[tokio::test]
    async fn a_database_of_each_earlier_migration_opens_and_keeps_its_rows() {
        let m5 = m5_version();
        let earlier: Vec<i64> = MIGRATOR
            .iter()
            .map(|migration| migration.version)
            .filter(|version| *version >= 2 && *version < m5)
            .collect();
        assert!(earlier.len() >= 5, "{earlier:?}");
        for stop in earlier {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join(DATABASE_FILE);
            run_migrations(&path, |version| version <= stop).await;
            let pool = SqlitePoolOptions::new()
                .max_connections(1)
                .connect_with(
                    SqliteConnectOptions::new()
                        .filename(&path)
                        .foreign_keys(true),
                )
                .await
                .unwrap();
            for statement in EARLIER_ROWS {
                sqlx::query(*statement).execute(&pool).await.unwrap();
            }
            let decided = stop >= m2_version();
            if decided {
                for statement in DECISION_ROWS {
                    sqlx::query(*statement).execute(&pool).await.unwrap();
                }
            }
            pool.close().await;
            run_migrations(&path, |version| version < m5).await;

            // The rows just before the M5 migration.
            let pool = SqlitePoolOptions::new()
                .max_connections(1)
                .connect_with(SqliteConnectOptions::new().filename(&path))
                .await
                .unwrap();
            let mut before = Vec::new();
            for (table, changed) in KEPT {
                let columns: Vec<String> = column_list(&pool, table)
                    .await
                    .into_iter()
                    .filter(|column| !changed.contains(&column.as_str()))
                    .collect();
                before.push((columns.clone(), snapshot(&pool, table, &columns).await));
            }
            let roster_before: Vec<(String, i64)> =
                sqlx::query_as("SELECT id, roster_rev FROM rooms ORDER BY id")
                    .fetch_all(&pool)
                    .await
                    .unwrap();
            pool.close().await;

            let store = Store::open(&path).await.unwrap();
            assert_eq!(
                store.schema_version().await.unwrap(),
                MIGRATOR
                    .iter()
                    .map(|migration| migration.version)
                    .max()
                    .unwrap(),
                "stop {stop}"
            );
            for ((table, _), (columns, rows)) in KEPT.iter().zip(&before) {
                assert_eq!(
                    &snapshot(&store.reader, table, columns).await,
                    rows,
                    "stop {stop}: the rows of {table}"
                );
            }
            // The rows read with their M5 fields.
            let room = store.room(&RoomId::from("r")).await.unwrap().unwrap();
            let r_before = roster_before.iter().find(|(id, _)| id == "r").unwrap().1;
            assert_eq!(i64::from(room.roster_rev), r_before + 1, "stop {stop}");
            assert_eq!(room.moderator_turns, 0);
            assert_eq!(
                room.settings,
                RoomSettings {
                    depth_cap: 4,
                    ..RoomSettings::default()
                }
            );
            // The closed room `c` has an active agent: it changes as `r`.
            let closed = store.room(&RoomId::from("c")).await.unwrap().unwrap();
            let c_before = roster_before.iter().find(|(id, _)| id == "c").unwrap().1;
            assert_eq!(i64::from(closed.roster_rev), c_before + 1, "stop {stop}");
            for (id, rev) in &roster_before {
                if id != "r" && id != "c" {
                    let other = store
                        .room(&RoomId::from(id.as_str()))
                        .await
                        .unwrap()
                        .unwrap();
                    assert_eq!(i64::from(other.roster_rev), *rev, "stop {stop}: {id}");
                }
            }
            for (id, roster_at) in [
                ("a", room.roster_rev),
                ("m", room.roster_rev),
                ("h", 0),
                ("x", 0),
                ("ca", closed.roster_rev),
                ("hc", 0),
            ] {
                let member = store.member(&MemberId::from(id)).await.unwrap().unwrap();
                assert_eq!(member.roster_at, roster_at, "stop {stop}: {id}");
                assert_eq!(member.replace_count, 0, "stop {stop}: {id}");
            }
            let lead = store.member(&MemberId::from("m")).await.unwrap().unwrap();
            assert!(lead.is_moderator);
            assert_eq!(lead.permission_preset, Some(PermissionPreset::FullAuto));
            assert_eq!(lead.worktree_path.as_deref(), Some("/repo/.wt/lead"));
            assert_eq!(lead.cwd.as_deref(), Some("/repo/.wt/lead"));
            let session = store
                .supervisor()
                .open_session_of(&lead.id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(session.replace_count, 0);
            let states: Vec<RoutingState> = store
                .messages(&room.id, None, 10, None)
                .await
                .unwrap()
                .iter()
                .map(|message| message.routing_state)
                .collect();
            assert_eq!(states.len(), 5, "stop {stop}");

            // One gate notice after the last message of the room with an
            // agent, and none in the other rooms.
            let events = store.room_events(&room.id, None, 10).await.unwrap();
            let notices: Vec<_> = events
                .iter()
                .filter(|event| event.kind == RoomEventKind::GateNotice)
                .collect();
            assert_eq!(notices.len(), 1, "stop {stop}: {events:?}");
            assert_eq!(notices[0].at_seq, 5);
            let events = store.room_events(&closed.id, None, 10).await.unwrap();
            let notices: Vec<_> = events
                .iter()
                .filter(|event| event.kind == RoomEventKind::GateNotice)
                .collect();
            assert_eq!(notices.len(), 1, "stop {stop}: {events:?}");
            assert_eq!(notices[0].at_seq, 5);
            let states: Vec<RoutingState> = store
                .messages(&closed.id, None, 10, None)
                .await
                .unwrap()
                .iter()
                .map(|message| message.routing_state)
                .collect();
            assert_eq!(
                states,
                [
                    RoutingState::Routed,
                    RoutingState::Dismissed,
                    RoutingState::NeedsHuman,
                    RoutingState::Answered,
                    RoutingState::Capped
                ],
                "stop {stop}"
            );

            // The decisions read with no notice. Then a notice seq written
            // by SQL reads back: the mapper reads the column (review of PR
            // #399, P2-3; issue 2.1 writes it in `decide_gate`).
            let decisions = store.decisions(&closed.id, 1, 5).await.unwrap();
            assert_eq!(decisions.len(), if decided { 3 } else { 0 }, "stop {stop}");
            assert!(
                decisions
                    .iter()
                    .all(|decision| decision.notice_seq.is_none())
            );
            if decided {
                sqlx::query(
                    "UPDATE routing_decisions SET notice_seq = 3 WHERE room_id = 'c' AND seq = 2",
                )
                .execute(&store.writer)
                .await
                .unwrap();
                let notices: Vec<Option<i64>> = store
                    .decisions(&closed.id, 1, 5)
                    .await
                    .unwrap()
                    .iter()
                    .map(|decision| decision.notice_seq)
                    .collect();
                assert_eq!(notices, [None, Some(3), None], "stop {stop}");
            }
            for other in ["empty", "gone"] {
                let events = store
                    .room_events(&RoomId::from(other), None, 10)
                    .await
                    .unwrap();
                assert!(
                    !events
                        .iter()
                        .any(|event| event.kind == RoomEventKind::GateNotice),
                    "stop {stop}: {other}: {events:?}"
                );
            }
            store.close().await;
        }
    }
}
