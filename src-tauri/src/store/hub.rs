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
//! The M2 methods of wave 0 (#213) that return [`StoreError::NotImplemented`]
//! are stubs with their final signatures. Issue #215 writes them.

use sqlx::SqlitePool;

use super::rows::{self, delivery_message_columns, room_columns};
use super::{StoreError, StoreResult};
use crate::model::{
    ContextRevs, Delivery, DeliveryState, InputId, MAX_DELIVERY_ATTEMPTS, MAX_TURN_INPUT_BYTES,
    Member, MemberId, MemberKind, MemberState, MemberStatus, Message, MessageKind, PauseReason,
    Room, RoomEvent, RoomEventKind, RoomId, RoomSettings, RoomState, RoutingDecision, RoutingState,
    Seq, TurnId, UnixMillis,
};

/// The writer of the hub tables. [`super::Store::take_hub_writer`] gives it
/// one time.
#[derive(Debug)]
pub struct HubWriter {
    /// Each method reads in its own transaction on this pool. The hub reads
    /// the rest through [`super::Store`].
    writer: SqlitePool,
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
    /// Deliveries in `in_turn` that went to `failed` at the last attempt.
    pub failed: u32,
}

/// The columns that the `RETURNING` clause of a delivery update gives. They
/// are the columns that [`rows::delivery_from_row`] reads.
macro_rules! returning_delivery {
    () => {
        " RETURNING room_id, seq, recipient, state, attempts, input_id, turn_id, \
         needs_routing, reflagged, routed_by, route_note"
    };
}

impl HubWriter {
    pub(super) fn new(writer: SqlitePool) -> Self {
        Self { writer }
    }

    /// Startup. Each delivery in `in_turn` goes to `pending` with
    /// `attempts + 1`, or to `failed` at `MAX_DELIVERY_ATTEMPTS`. The input ID
    /// of each one is cleared. Each agent member of a room that is not closed
    /// gets the status `starting`, with no error and no route. A removed
    /// member keeps its status.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn recover(&mut self) -> StoreResult<RecoveryReport> {
        let mut tx = rows::begin_write(&self.writer).await?;
        let states: Vec<String> = sqlx::query_scalar(
            "UPDATE deliveries SET \
               state = CASE WHEN attempts + 1 >= ?1 THEN ?2 ELSE ?3 END, \
               attempts = attempts + 1, input_id = NULL \
             WHERE state = ?4 RETURNING state",
        )
        .bind(i64::from(MAX_DELIVERY_ATTEMPTS))
        .bind(DeliveryState::Failed.as_str())
        .bind(DeliveryState::Pending.as_str())
        .bind(DeliveryState::InTurn.as_str())
        .fetch_all(&mut *tx)
        .await?;

        let mut report = RecoveryReport::default();
        for state in states {
            if state == DeliveryState::Failed.as_str() {
                report.failed += 1;
            } else {
                report.reset_to_pending += 1;
            }
        }

        let starting = MemberStatus::new(MemberState::Starting);
        sqlx::query(
            "UPDATE members SET state = ?1, status_json = ?2 \
             WHERE kind = ?3 AND removed_at IS NULL \
               AND room_id IN (SELECT id FROM rooms WHERE state != ?4)",
        )
        .bind(starting.state.as_str())
        .bind(rows::status_json(&starting)?)
        .bind(MemberKind::Agent.as_str())
        .bind(RoomState::Closed.as_str())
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
               brief_rev, close_proposal_seq) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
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

        for member in members {
            sqlx::query(
                "INSERT INTO members (id, room_id, name, kind, role, is_moderator, provider, \
                   model, effort, prompt, permission_preset, launch_env, cwd, state, \
                   status_json, joined_seq, removed_at, worktree_path, branch, catch_up_json, \
                   seen_json) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(member.id.as_str())
            .bind(room.id.as_str())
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
            .execute(&mut *tx)
            .await
            .map_err(|error| {
                rows::write_error(
                    error,
                    || {
                        format!(
                            "member {:?} ({}) of room {}: the name, the ID or the moderator is not unique",
                            member.name, member.id, room.id
                        )
                    },
                    || format!("member {:?} ({}): room {} does not exist", member.name, member.id, room.id),
                )
            })?;
        }

        tx.commit().await?;
        Ok(())
    }

    /// Reads and increments `rooms.next_seq`, inserts the message and one
    /// `pending` delivery for each recipient. One transaction.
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
        let room = &draft.room_id;

        let seq: Option<Seq> = sqlx::query_scalar(
            "UPDATE rooms SET next_seq = next_seq + 1 WHERE id = ? RETURNING next_seq - 1",
        )
        .bind(room.as_str())
        .fetch_optional(&mut *tx)
        .await?;
        let seq = seq.ok_or_else(|| StoreError::NotFound(format!("room {room}")))?;

        for member in std::iter::once(&draft.from).chain(recipients) {
            let found: Option<i64> =
                sqlx::query_scalar("SELECT 1 FROM members WHERE id = ? AND room_id = ?")
                    .bind(member.as_str())
                    .bind(room.as_str())
                    .fetch_optional(&mut *tx)
                    .await?;
            if found.is_none() {
                return Err(StoreError::NotFound(format!(
                    "member {member} in room {room}"
                )));
            }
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
            created_at: rows::now_millis(),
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
        .execute(&mut *tx)
        .await
        .map_err(|error| {
            rows::write_error(
                error,
                || format!("message {seq} of room {room} exists"),
                || format!("message {seq} of room {room}: the message of reply_to does not exist"),
            )
        })?;

        for recipient in recipients {
            sqlx::query(
                "INSERT INTO deliveries (room_id, seq, recipient, state) VALUES (?, ?, ?, ?)",
            )
            .bind(room.as_str())
            .bind(seq)
            .bind(recipient.as_str())
            .bind(DeliveryState::Pending.as_str())
            .execute(&mut *tx)
            .await
            .map_err(|error| {
                rows::write_error(
                    error,
                    || {
                        format!(
                            "message {seq} of room {room}: recipient {recipient} occurs two times"
                        )
                    },
                    || {
                        format!(
                            "message {seq} of room {room}: recipient {recipient} does not exist"
                        )
                    },
                )
            })?;
        }

        tx.commit().await?;
        Ok(message)
    }

    /// Sets each `pending` delivery of the member to `in_turn` with this
    /// input. Returns the deliveries with their messages, in `seq` order.
    /// Returns nothing when the room is not `running`. The result holds only
    /// the deliveries that this call changed: a delivery that is already
    /// `in_turn`, also with the same input ID, is not in it.
    ///
    /// One claim takes at most 64 KiB (`MAX_TURN_INPUT_BYTES`) of message bodies
    /// (`docs/design.md`, section 3.3, "Size limit"). It takes the pending
    /// deliveries in `seq` order while the sum of their body bytes stays at
    /// or below the limit, and always the first one, also when its body alone
    /// is larger. The other deliveries stay `pending` for the next claim.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] when the member does not exist.
    pub async fn claim_deliveries(
        &mut self,
        member: &MemberId,
        input: &InputId,
    ) -> StoreResult<Vec<(Delivery, Message)>> {
        let mut tx = rows::begin_write(&self.writer).await?;
        let room_state: Option<String> = sqlx::query_scalar(
            "SELECT r.state FROM members m JOIN rooms r ON r.id = m.room_id WHERE m.id = ?",
        )
        .bind(member.as_str())
        .fetch_optional(&mut *tx)
        .await?;
        let room_state: RoomState = room_state
            .ok_or_else(|| StoreError::NotFound(format!("member {member}")))?
            .parse()
            .map_err(|error| StoreError::Corrupt(format!("rooms.state: {error}")))?;
        if room_state != RoomState::Running {
            return Ok(Vec::new());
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
                 WHERE d.recipient = ?3 AND d.state = ?4 \
                 WINDOW w AS (ORDER BY d.room_id, d.seq ROWS UNBOUNDED PRECEDING)) \
               WHERE n = 1 OR total <= ?5) \
             RETURNING rowid",
        )
        .bind(DeliveryState::InTurn.as_str())
        .bind(input.as_str())
        .bind(member.as_str())
        .bind(DeliveryState::Pending.as_str())
        .bind(i64::try_from(MAX_TURN_INPUT_BYTES).unwrap_or(i64::MAX))
        .fetch_all(&mut *tx)
        .await?;

        let claimed = sqlx::query(concat!(
            "SELECT ",
            delivery_message_columns!(),
            " FROM deliveries d JOIN messages m ON m.room_id = d.room_id AND m.seq = d.seq \
             WHERE d.rowid IN (SELECT value FROM json_each(?)) ORDER BY d.room_id, d.seq"
        ))
        .bind(rows::to_json(&changed, "rowid")?)
        .fetch_all(&mut *tx)
        .await?
        .iter()
        .map(rows::delivery_and_message_from_row)
        .collect::<StoreResult<Vec<_>>>()?;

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
    ///   ID.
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
        let mut tx = rows::begin_write(&self.writer).await?;
        // Parameters ?1 to ?3 are the same in each query. ?4 and later are
        // the new values of the outcome.
        let query = match outcome {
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
                   state = CASE WHEN attempts + 1 >= ?4 THEN ?5 ELSE ?6 END, \
                   attempts = attempts + 1, input_id = NULL \
                 WHERE recipient = ?1 AND state = ?2 \
                   AND input_id IN (SELECT value FROM json_each(?3))",
                returning_delivery!()
            )),
            InputOutcome::Retry {
                count_attempt: false,
            } => sqlx::query(concat!(
                "UPDATE deliveries SET state = ?4, input_id = NULL \
                 WHERE recipient = ?1 AND state = ?2 \
                   AND input_id IN (SELECT value FROM json_each(?3))",
                returning_delivery!()
            )),
        }
        .bind(member.as_str())
        .bind(DeliveryState::InTurn.as_str())
        .bind(inputs);
        let query = match outcome {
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
    /// (`docs/design-m2.md`, section 5.3).
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Conflict`] when that message is decided.
    pub async fn append_reply(
        &mut self,
        draft: &NewMessage,
        recipients: &[MemberId],
        decision: &RoutingDecision,
    ) -> StoreResult<Message> {
        let _ = (draft, recipients, decision);
        Err(StoreError::NotImplemented)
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
        let _ = (room, brief, settings);
        Err(StoreError::NotImplemented)
    }

    /// Writes the quiet flag of a room.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] when the room does not exist.
    pub async fn set_quiet(&mut self, room: &RoomId, quiet: bool) -> StoreResult<()> {
        let _ = (room, quiet);
        Err(StoreError::NotImplemented)
    }

    /// Moves the read `seq` of the human forward. It never moves back.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] when the room does not exist.
    pub async fn set_read_seq(&mut self, room: &RoomId, seq: Seq) -> StoreResult<()> {
        let _ = (room, seq);
        Err(StoreError::NotImplemented)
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
    /// Returns [`StoreError::NotFound`] when the room does not exist.
    pub async fn set_close_proposal(&mut self, room: &RoomId, seq: Option<Seq>) -> StoreResult<()> {
        let _ = (room, seq);
        Err(StoreError::NotImplemented)
    }

    /// Inserts a late joiner with `joined_seq` = the next `seq`, and adds 1
    /// to `roster_rev` of its room. Returns the room.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Conflict`] when the name is taken in the room,
    /// also by a removed member.
    pub async fn add_member(&mut self, member: &Member) -> StoreResult<Room> {
        let _ = member;
        Err(StoreError::NotImplemented)
    }

    /// Sets `removed_at`, adds 1 to `roster_rev`, and sets each `pending`
    /// delivery of the member to `failed`. Returns the `seq` of each message
    /// whose delivery failed.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] when the member does not exist.
    pub async fn remove_member(
        &mut self,
        member: &MemberId,
        at: UnixMillis,
    ) -> StoreResult<Vec<Seq>> {
        let _ = (member, at);
        Err(StoreError::NotImplemented)
    }

    /// Writes the revisions that the agent has (`docs/design-m2.md`,
    /// section 7.1).
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] when the member does not exist.
    pub async fn set_seen(&mut self, member: &MemberId, seen: &ContextRevs) -> StoreResult<()> {
        let _ = (member, seen);
        Err(StoreError::NotImplemented)
    }

    /// One transaction: the decision row, the routing state of the message,
    /// and for a route one `pending` delivery for each recipient with
    /// `routed_by` and `route_note`. Returns the message.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Conflict`] when the message is decided.
    pub async fn decide(
        &mut self,
        decision: &RoutingDecision,
        recipients: &[MemberId],
        new_state: RoutingState,
    ) -> StoreResult<Message> {
        let _ = (decision, recipients, new_state);
        Err(StoreError::NotImplemented)
    }

    /// Sets the routing state of a message from `from` to `to`. `false`
    /// when the message is not in `from`.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn set_routing_state(
        &mut self,
        room: &RoomId,
        seq: Seq,
        from: RoutingState,
        to: RoutingState,
    ) -> StoreResult<bool> {
        let _ = (room, seq, from, to);
        Err(StoreError::NotImplemented)
    }

    /// Continue: depth 0, the routing state and the deliveries of a `capped`
    /// message, in one transaction. Returns the message.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Conflict`] when the message is not `capped`.
    pub async fn release_capped(
        &mut self,
        room: &RoomId,
        seq: Seq,
        state: RoutingState,
        recipients: &[MemberId],
        needs_routing: bool,
    ) -> StoreResult<Message> {
        let _ = (room, seq, state, recipients, needs_routing);
        Err(StoreError::NotImplemented)
    }

    /// The re-flag: a `done` `needs_routing` delivery of the moderator back
    /// to `pending` with `reflagged = 1`. `false` when no such delivery with
    /// `reflagged = 0` exists.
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
        let _ = (room, seq, moderator);
        Err(StoreError::NotImplemented)
    }

    /// Closes each `pending` `needs_routing` delivery of the member whose
    /// message is decided: `done`, with no turn. Returns the count.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn close_decided(&mut self, member: &MemberId) -> StoreResult<u32> {
        let _ = member;
        Err(StoreError::NotImplemented)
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
        let _ = (room, kind, at);
        Err(StoreError::NotImplemented)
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
    async fn recover_resets_in_turn_deliveries_and_restarts_the_agents_of_open_rooms() {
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
        let sleeper = agent(&closed, "sleeper");
        writer
            .create_room(&closed, std::slice::from_ref(&sleeper))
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
        };
        for member in [&h, &fresh, &tired, &finished, &waiting, &removed, &sleeper] {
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

        // Each agent of the open room starts again, with no error.
        for member in [&fresh, &tired, &finished, &waiting] {
            let status = store.member(&member.id).await.unwrap().unwrap().status;
            assert_eq!(
                status,
                MemberStatus::new(MemberState::Starting),
                "{}",
                member.name
            );
        }
        // The human, a removed agent and an agent of a closed room keep their
        // status.
        for member in [&h, &removed, &sleeper] {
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
            },
            MemberStatus {
                state: MemberState::Idle,
                error: None,
                route: Some(Route::ApiKey),
                hold: None,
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
        assert_eq!((room.roster_rev, room.brief_rev), (0, 0));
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
}
