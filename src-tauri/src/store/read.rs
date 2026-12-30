//! The reads of the store (`docs/design.md`, section 3.3;
//! `docs/design-m2.md`, section 4.2). Any task can call them. Each one is one
//! read on the read pool.
//!
//! A read that the hub runs often reads an index. A test checks the query
//! plan of each such read.

use super::rows::{
    self, decision_columns, delivery_columns, delivery_message_columns, member_columns,
    message_columns, room_columns, room_event_columns,
};
use std::collections::HashSet;

use futures::TryStreamExt;

use super::supervisor::{TurnEventRow, TurnRow};
use super::{Store, StoreError, StoreResult};
use crate::model::{
    Delivery, DeliveryState, Member, MemberId, Message, ProviderId, Room, RoomEvent, RoomId,
    RoutingDecision, Seq, SessionId, TurnId, UnixMillis,
};

/// A room with its members and the pending count of each member, as one
/// read transaction saw them ([`Store::room_snapshot`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomRows {
    pub room: Room,
    /// Also the removed members, in the order in which they joined.
    pub members: Vec<Member>,
    /// As [`Store::pending_counts`] gives them.
    pub pending: Vec<(MemberId, u32)>,
}

/// The query of [`Store::room`]. [`Store::room_snapshot`] runs the same text.
const ROOM_BY_ID: &str = concat!("SELECT ", room_columns!(), " FROM rooms WHERE id = ?");

/// The query of [`Store::members`]. [`Store::room_snapshot`] runs the same
/// text.
const MEMBERS_OF_ROOM: &str = concat!(
    "SELECT ",
    member_columns!(),
    " FROM members WHERE room_id = ? ORDER BY joined_seq, rowid"
);

/// The query of [`Store::pending_counts`] and [`Store::room_snapshot`]. The
/// hub runs it for each post, so it must not read the full history of the
/// room. It starts from the members of the room (the index of
/// `UNIQUE (room_id, name)`) and reads only the `pending` deliveries of each
/// member (the index `deliveries_by_recipient`). A member is in one room, so
/// its deliveries are deliveries of that room. A test checks the query plan.
///
/// M5 (`docs/design-m5.md`, sections 8.2 and 5.5): a re-flagged delivery
/// (`reflagged = 1`) counts. A re-flagged gate delivery is a normal
/// `pending` row: the hub wakes the moderator for it, and the claim takes
/// it. (The M2 query that left it out went with the switch of the gate,
/// issue 4.1.)
const PENDING_COUNTS_GATE: &str = "SELECT m.id AS recipient, COUNT(*) AS pending FROM members m \
     JOIN deliveries d ON d.recipient = m.id AND d.state = ?2 \
     WHERE m.room_id = ?1 GROUP BY m.id ORDER BY m.id";

impl Store {
    /// Each room, in the order of creation.
    ///
    /// # Errors
    ///
    /// Returns a [`super::StoreError`].
    pub async fn rooms(&self) -> StoreResult<Vec<Room>> {
        let rows = sqlx::query(concat!(
            "SELECT ",
            room_columns!(),
            " FROM rooms ORDER BY created_at, rowid"
        ))
        .fetch_all(&self.reader)
        .await?;
        rows.iter().map(rows::room_from_row).collect()
    }

    /// One room.
    ///
    /// # Errors
    ///
    /// Returns a [`super::StoreError`].
    pub async fn room(&self, id: &RoomId) -> StoreResult<Option<Room>> {
        let row = sqlx::query(ROOM_BY_ID)
            .bind(id.as_str())
            .fetch_optional(&self.reader)
            .await?;
        row.as_ref().map(rows::room_from_row).transpose()
    }

    /// The members of a room, also the removed members, in the order in
    /// which they joined.
    ///
    /// # Errors
    ///
    /// Returns a [`super::StoreError`].
    pub async fn members(&self, room: &RoomId) -> StoreResult<Vec<Member>> {
        let rows = sqlx::query(MEMBERS_OF_ROOM)
            .bind(room.as_str())
            .fetch_all(&self.reader)
            .await?;
        rows.iter().map(rows::member_from_row).collect()
    }

    /// One member.
    ///
    /// # Errors
    ///
    /// Returns a [`super::StoreError`].
    pub async fn member(&self, id: &MemberId) -> StoreResult<Option<Member>> {
        let row = sqlx::query(concat!(
            "SELECT ",
            member_columns!(),
            " FROM members WHERE id = ?"
        ))
        .bind(id.as_str())
        .fetch_optional(&self.reader)
        .await?;
        row.as_ref().map(rows::member_from_row).transpose()
    }

    /// Messages with `seq > after`, in order. `after: None` gives the last
    /// `limit` messages. `from` keeps only the messages of that member. Each
    /// case gives at most `limit` messages.
    ///
    /// # Errors
    ///
    /// Returns a [`super::StoreError`].
    pub async fn messages(
        &self,
        room: &RoomId,
        after: Option<Seq>,
        limit: u32,
        from: Option<&MemberId>,
    ) -> StoreResult<Vec<Message>> {
        let from = from.map(MemberId::as_str);
        let query = match after {
            Some(after) => sqlx::query(concat!(
                "SELECT ",
                message_columns!(),
                " FROM messages m WHERE m.room_id = ?1 AND m.seq > ?2 \
                 AND (?3 IS NULL OR m.from_member = ?3) ORDER BY m.seq LIMIT ?4"
            ))
            .bind(room.as_str())
            .bind(after)
            .bind(from)
            .bind(i64::from(limit)),
            None => sqlx::query(concat!(
                "SELECT * FROM (SELECT ",
                message_columns!(),
                " FROM messages m WHERE m.room_id = ?1 \
                 AND (?2 IS NULL OR m.from_member = ?2) ORDER BY m.seq DESC LIMIT ?3) \
                 ORDER BY seq"
            ))
            .bind(room.as_str())
            .bind(from)
            .bind(i64::from(limit)),
        };
        let rows = query.fetch_all(&self.reader).await?;
        rows.iter().map(rows::message_from_row).collect()
    }

    /// The deliveries of one message, in the order of the recipients.
    ///
    /// # Errors
    ///
    /// Returns a [`super::StoreError`].
    pub async fn deliveries(&self, room: &RoomId, seq: Seq) -> StoreResult<Vec<Delivery>> {
        let rows = sqlx::query(concat!(
            "SELECT ",
            delivery_columns!(),
            " FROM deliveries d WHERE d.room_id = ? AND d.seq = ? ORDER BY d.rowid"
        ))
        .bind(room.as_str())
        .bind(seq)
        .fetch_all(&self.reader)
        .await?;
        rows.iter().map(rows::delivery_from_row).collect()
    }

    /// The count of `pending` deliveries of each member of the room that has
    /// one or more, in the order of the member IDs. A re-flagged delivery is
    /// not counted: it starts no turn by itself (PRD 7.3).
    ///
    /// # Errors
    ///
    /// Returns a [`super::StoreError`].
    pub async fn pending_counts(&self, room: &RoomId) -> StoreResult<Vec<(MemberId, u32)>> {
        let rows = sqlx::query(PENDING_COUNTS_GATE)
            .bind(room.as_str())
            .bind(DeliveryState::Pending.as_str())
            .fetch_all(&self.reader)
            .await?;
        rows.iter().map(pending_count_from_row).collect()
    }

    /// A room with its members and their pending counts, from one read
    /// transaction: the three parts are one point in time. It runs the
    /// queries of [`Self::room`], [`Self::members`] and
    /// [`Self::pending_counts`]. `None` for an unknown room. `get_room`
    /// reads its snapshot with it.
    ///
    /// # Errors
    ///
    /// Returns a [`super::StoreError`].
    pub async fn room_snapshot(&self, id: &RoomId) -> StoreResult<Option<RoomRows>> {
        let mut tx = self.reader.begin().await?;
        let Some(room) = sqlx::query(ROOM_BY_ID)
            .bind(id.as_str())
            .fetch_optional(&mut *tx)
            .await?
        else {
            return Ok(None);
        };
        let room = rows::room_from_row(&room)?;
        between_snapshot_reads().await;
        let members = sqlx::query(MEMBERS_OF_ROOM)
            .bind(id.as_str())
            .fetch_all(&mut *tx)
            .await?
            .iter()
            .map(rows::member_from_row)
            .collect::<StoreResult<Vec<_>>>()?;
        let pending = sqlx::query(PENDING_COUNTS_GATE)
            .bind(id.as_str())
            .bind(DeliveryState::Pending.as_str())
            .fetch_all(&mut *tx)
            .await?
            .iter()
            .map(pending_count_from_row)
            .collect::<StoreResult<Vec<_>>>()?;
        tx.commit().await?;
        Ok(Some(RoomRows {
            room,
            members,
            pending,
        }))
    }

    /// The deliveries of the member in `in_turn`, with their messages, in
    /// `seq` order. The hub reads the depths of the open inputs of a member
    /// from them after a restart (`docs/design.md`, section 4.1, step 3).
    ///
    /// # Errors
    ///
    /// Returns a [`super::StoreError`].
    pub async fn in_turn_deliveries(
        &self,
        member: &MemberId,
    ) -> StoreResult<Vec<(Delivery, Message)>> {
        let rows = sqlx::query(concat!(
            "SELECT ",
            delivery_message_columns!(),
            " FROM deliveries d JOIN messages m ON m.room_id = d.room_id AND m.seq = d.seq \
             WHERE d.recipient = ? AND d.state = ? ORDER BY d.room_id, d.seq"
        ))
        .bind(member.as_str())
        .bind(DeliveryState::InTurn.as_str())
        .fetch_all(&self.reader)
        .await?;
        rows.iter()
            .map(rows::delivery_and_message_from_row)
            .collect()
    }

    /// The recipient of each `failed` delivery of the messages with
    /// `first <= seq <= last`, in `seq` order. `read_messages` fills
    /// `MessageView.failed_for` with one read.
    ///
    /// # Errors
    ///
    /// Returns a [`super::StoreError`].
    pub async fn failed_deliveries(
        &self,
        room: &RoomId,
        first: Seq,
        last: Seq,
    ) -> StoreResult<Vec<(Seq, MemberId)>> {
        let rows = sqlx::query(
            "SELECT seq, recipient FROM deliveries \
             WHERE room_id = ? AND seq BETWEEN ? AND ? AND state = ? ORDER BY seq, rowid",
        )
        .bind(room.as_str())
        .bind(first)
        .bind(last)
        .bind(DeliveryState::Failed.as_str())
        .fetch_all(&self.reader)
        .await?;
        rows.iter().map(rows::seq_and_member_from_row).collect()
    }

    /// A value of `app_meta`, for example `cli.path.<provider id>`.
    ///
    /// # Errors
    ///
    /// Returns a [`super::StoreError`].
    pub async fn setting(&self, key: &str) -> StoreResult<Option<String>> {
        let value = sqlx::query_scalar("SELECT value FROM app_meta WHERE key = ?")
            .bind(key)
            .fetch_optional(&self.reader)
            .await?;
        Ok(value)
    }
}

/// The M2 reads (`docs/design-m2.md`, section 4.2).
impl Store {
    /// The routing decisions of the messages with `first <= seq <= last`, in
    /// `seq` order. `read_messages` fills `MessageView.decision` with one
    /// read.
    ///
    /// # Errors
    ///
    /// Returns a [`super::StoreError`].
    pub async fn decisions(
        &self,
        room: &RoomId,
        first: Seq,
        last: Seq,
    ) -> StoreResult<Vec<RoutingDecision>> {
        let rows = sqlx::query(concat!(
            "SELECT ",
            decision_columns!(),
            " FROM routing_decisions WHERE room_id = ? AND seq BETWEEN ? AND ? ORDER BY seq"
        ))
        .bind(room.as_str())
        .bind(first)
        .bind(last)
        .fetch_all(&self.reader)
        .await?;
        rows.iter().map(rows::decision_from_row).collect()
    }

    /// The room events with `id > after_id`, in order, at most `limit`.
    /// `after_id: None` gives the last `limit` events.
    ///
    /// # Errors
    ///
    /// Returns a [`super::StoreError`].
    pub async fn room_events(
        &self,
        room: &RoomId,
        after_id: Option<i64>,
        limit: u32,
    ) -> StoreResult<Vec<RoomEvent>> {
        let query = match after_id {
            Some(after) => sqlx::query(concat!(
                "SELECT ",
                room_event_columns!(),
                " FROM room_events WHERE room_id = ?1 AND id > ?2 ORDER BY id LIMIT ?3"
            ))
            .bind(room.as_str())
            .bind(after)
            .bind(i64::from(limit)),
            None => sqlx::query(concat!(
                "SELECT * FROM (SELECT ",
                room_event_columns!(),
                " FROM room_events WHERE room_id = ?1 ORDER BY id DESC LIMIT ?2) ORDER BY id"
            ))
            .bind(room.as_str())
            .bind(i64::from(limit)),
        };
        let rows = query.fetch_all(&self.reader).await?;
        rows.iter().map(rows::room_event_from_row).collect()
    }

    /// The last `limit` room events with `id < before_id`, in order (the page
    /// before an event that the UI has; `docs/design-m2.md`, section 11.3).
    ///
    /// # Errors
    ///
    /// Returns a [`super::StoreError`].
    pub async fn room_events_before(
        &self,
        room: &RoomId,
        before_id: i64,
        limit: u32,
    ) -> StoreResult<Vec<RoomEvent>> {
        let rows = sqlx::query(concat!(
            "SELECT * FROM (SELECT ",
            room_event_columns!(),
            " FROM room_events WHERE room_id = ?1 AND id < ?2 ORDER BY id DESC LIMIT ?3)",
            " ORDER BY id"
        ))
        .bind(room.as_str())
        .bind(before_id)
        .bind(i64::from(limit))
        .fetch_all(&self.reader)
        .await?;
        rows.iter().map(rows::room_event_from_row).collect()
    }

    /// Each message in `needs_routing` of each room, with its time of
    /// creation, in the order of the rooms and `seq`: the escalation timer
    /// reads it at startup. It reads the index `messages_undecided`. A
    /// closed room is in the result: the hub leaves it out.
    ///
    /// # Errors
    ///
    /// Returns a [`super::StoreError`].
    pub async fn undecided(&self) -> StoreResult<Vec<(RoomId, Seq, UnixMillis)>> {
        let rows: Vec<(String, Seq, UnixMillis)> =
            sqlx::query_as(UNDECIDED).fetch_all(&self.reader).await?;
        Ok(rows
            .into_iter()
            .map(|(room, seq, created_at)| (RoomId(room), seq, created_at))
            .collect())
    }

    /// The count of messages of the room in `needs_human`
    /// (`RoomSummary.needsRouting`). It reads the index `messages_undecided`.
    ///
    /// # Errors
    ///
    /// Returns a [`super::StoreError`].
    pub async fn needs_human_count(&self, room: &RoomId) -> StoreResult<u32> {
        let count: i64 = sqlx::query_scalar(NEEDS_HUMAN_COUNT)
            .bind(room.as_str())
            .fetch_one(&self.reader)
            .await?;
        Ok(rows::count(u64::try_from(count).unwrap_or(0)))
    }

    /// The messages of a member in the room with `created_at >= since`,
    /// newest first, at most 200: the duplicate check of PRD 7.5. Two
    /// messages with the same time come in the order of `seq`, the last
    /// first.
    ///
    /// # Errors
    ///
    /// Returns a [`super::StoreError`].
    pub async fn recent_messages_of(
        &self,
        room: &RoomId,
        from: &MemberId,
        since: UnixMillis,
    ) -> StoreResult<Vec<Message>> {
        let rows = sqlx::query(RECENT_MESSAGES_OF)
            .bind(room.as_str())
            .bind(from.as_str())
            .bind(since)
            .fetch_all(&self.reader)
            .await?;
        rows.iter().map(rows::message_from_row).collect()
    }

    /// The members of the room with a delivery `in_turn`: the taken turn
    /// slots (PRD 7.5). It reads the index `deliveries_in_turn`.
    ///
    /// # Errors
    ///
    /// Returns a [`super::StoreError`].
    pub async fn turn_slots(&self, room: &RoomId) -> StoreResult<Vec<MemberId>> {
        let ids: Vec<String> = sqlx::query_scalar(TURN_SLOTS)
            .bind(room.as_str())
            .fetch_all(&self.reader)
            .await?;
        Ok(ids.into_iter().map(MemberId).collect())
    }

    /// The start time of each turn of the member with `started_at >= since`,
    /// oldest first: the turn rate of PRD 7.5. A turn that made no progress
    /// (`counted = 0`, [`super::HubWriter::finish_inputs`]) is left out. It
    /// reads the index `turns_by_member`.
    ///
    /// # Errors
    ///
    /// Returns a [`super::StoreError`].
    pub async fn turn_starts(
        &self,
        member: &MemberId,
        since: UnixMillis,
    ) -> StoreResult<Vec<UnixMillis>> {
        let starts = sqlx::query_scalar(TURN_STARTS)
            .bind(member.as_str())
            .bind(since)
            .fetch_all(&self.reader)
            .await?;
        Ok(starts)
    }

    /// The catch-up: the last `count` messages of the room with
    /// `seq < before`, in `seq` order.
    ///
    /// M5 (`docs/design-m5.md`, sections 7.4 and 8.2): `reader` is the
    /// member that gets the catch-up. The read leaves out, for it:
    ///
    /// - a message of an agent that waits for a gate decision or was refused
    ///   (`needs_routing`, `needs_human`, `dismissed`), and a decision notice
    ///   that is not addressed to the reader, when the reader is not its
    ///   sender and not the active moderator (section 7.5). So the catch-up
    ///   never shows a body that `read_log` withholds;
    /// - a message with a `pending` or `in_turn` delivery for the reader: it
    ///   comes to the reader as a delivery, so a new session of the moderator
    ///   does not read a waiting message two times.
    ///
    /// `count` counts the messages that the reader gets.
    ///
    /// The second rule changed what a test of M3 sees: the first turn of
    /// Start fresh no longer repeats a message that waits for the reader as
    /// a delivery (issue 4.1 of M5).
    ///
    /// # Errors
    ///
    /// Returns a [`super::StoreError`].
    pub async fn messages_before(
        &self,
        room: &RoomId,
        reader: &MemberId,
        before: Seq,
        count: u32,
    ) -> StoreResult<Vec<Message>> {
        let rows = sqlx::query(MESSAGES_BEFORE)
            .bind(room.as_str())
            .bind(before)
            .bind(reader.as_str())
            .bind(reader.as_str())
            .bind(reader.as_str())
            .bind(reader.as_str())
            .bind(i64::from(count))
            .fetch_all(&self.reader)
            .await?;
        rows.iter().map(rows::message_from_row).collect()
    }
}

/// The query of [`Store::messages_before`]: the rules of
/// `docs/design-m5.md`, sections 7.4 and 7.5, for the reader. A message is
/// left out when the reader has a live delivery of it, or when the reader is
/// not its sender and not the active moderator, and it is a decision notice
/// that is not addressed to the reader, or a message of an agent that waits
/// or was refused. A message of the human is never withheld (PRD 7.2). The
/// parameters: the room, `before`, the reader four times, the count.
const MESSAGES_BEFORE: &str = concat!(
    "SELECT * FROM (SELECT ",
    message_columns!(),
    " FROM messages m WHERE m.room_id = ? AND m.seq < ? \
       AND NOT EXISTS (SELECT 1 FROM deliveries d WHERE d.room_id = m.room_id \
         AND d.seq = m.seq AND d.recipient = ? AND d.state IN ('pending', 'in_turn')) \
       AND (m.from_member = ? \
         OR EXISTS (SELECT 1 FROM members r WHERE r.id = ? AND r.room_id = m.room_id \
           AND r.is_moderator = 1 AND r.removed_at IS NULL) \
         OR (m.kind = 'decision' \
           AND EXISTS (SELECT 1 FROM json_each(m.to_json) t WHERE t.value = ?)) \
         OR (m.kind <> 'decision' \
           AND (m.routing_state NOT IN ('needs_routing', 'needs_human', 'dismissed') \
             OR NOT EXISTS (SELECT 1 FROM members s WHERE s.id = m.from_member \
               AND s.kind = 'agent')))) \
     ORDER BY m.seq DESC LIMIT ?) ORDER BY seq"
);

/// The query of [`Store::needs_human_count`]. The states are literals, not
/// parameters: SQLite uses the partial index `messages_undecided` only when
/// the query text holds its condition (`IN` of the index is not implied by
/// `=`). A test checks the text and the plan.
const NEEDS_HUMAN_COUNT: &str = "SELECT COUNT(*) FROM messages WHERE room_id = ? \
     AND routing_state IN ('needs_routing', 'needs_human') AND routing_state = 'needs_human'";

/// The query of [`Store::waiting_count`], on the index `messages_undecided`
/// as [`NEEDS_HUMAN_COUNT`].
const WAITING_COUNT: &str = "SELECT COUNT(*) FROM messages WHERE room_id = ? \
     AND routing_state IN ('needs_routing', 'needs_human') AND routing_state = 'needs_routing'";

/// The query of [`Store::undecided`]. It repeats the condition of the partial
/// index `messages_undecided`, as [`NEEDS_HUMAN_COUNT`] does, so SQLite reads
/// only the undecided messages and not each message of each room.
const UNDECIDED: &str = "SELECT room_id, seq, created_at FROM messages \
     WHERE routing_state IN ('needs_routing', 'needs_human') \
       AND routing_state = 'needs_routing' ORDER BY room_id, seq";

/// The query of [`Store::turn_slots`]. The state is a literal for the
/// partial index `deliveries_in_turn`, as in [`NEEDS_HUMAN_COUNT`].
const TURN_SLOTS: &str = "SELECT DISTINCT recipient FROM deliveries \
     WHERE room_id = ? AND state = 'in_turn' ORDER BY recipient";

/// The query of [`Store::recent_messages_of`]. It reads the index
/// `messages_by_sender`: the duplicate check runs it on each post, so it must
/// not walk the messages of the room. A test checks the plan.
const RECENT_MESSAGES_OF: &str = concat!(
    "SELECT ",
    message_columns!(),
    " FROM messages m WHERE m.room_id = ? AND m.from_member = ? AND m.created_at >= ? \
     ORDER BY m.created_at DESC, m.seq DESC LIMIT 200"
);

/// The query of [`Store::turn_starts`].
/// A turn with `counted = 0` made no progress (a rate limit), so the turn
/// rate leaves it out (`docs/design-m2.md`, section 5.5).
const TURN_STARTS: &str = "SELECT started_at FROM turns \
     WHERE member_id = ? AND started_at >= ? AND counted = 1 ORDER BY started_at";

/// [`Store::room_snapshot`] awaits it after the read of the room and before
/// the other reads. Outside the tests it does nothing.
#[cfg(not(test))]
fn between_snapshot_reads() -> std::future::Ready<()> {
    std::future::ready(())
}

/// The hook of a test: the first sender tells the test that the snapshot
/// read the room, and the snapshot continues when the receiver gets a value.
/// Only the task of the test sees it.
#[cfg(test)]
type SnapshotHook = std::sync::Mutex<
    Option<(
        tokio::sync::oneshot::Sender<()>,
        tokio::sync::oneshot::Receiver<()>,
    )>,
>;

#[cfg(test)]
tokio::task_local! {
    static BETWEEN_SNAPSHOT_READS: SnapshotHook;
}

/// In a test, waits at the hook of [`BETWEEN_SNAPSHOT_READS`] when the task
/// has one. A test commits a write there.
#[cfg(test)]
async fn between_snapshot_reads() {
    let hook = BETWEEN_SNAPSHOT_READS
        .try_with(|hook| {
            hook.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
        })
        .ok()
        .flatten();
    if let Some((reached, resume)) = hook {
        let _ = reached.send(());
        let _ = resume.await;
    }
}

/// One row of [`PENDING_COUNTS_GATE`].
fn pending_count_from_row(row: &sqlx::sqlite::SqliteRow) -> StoreResult<(MemberId, u32)> {
    Ok((
        MemberId(rows::get_text(row, "recipient")?),
        rows::get_u32(row, "pending")?,
    ))
}

/// The member of a session row with this vendor ID, also of an ended row,
/// else of an active member that adopts this ID. It uses `sessions_by_vendor`
/// and `one_adopter`.
pub(super) const SESSION_OWNER: &str = "SELECT member_id FROM sessions WHERE vendor_session_id = ?1 \
     UNION ALL \
     SELECT id FROM members WHERE adopt_session = ?1 AND removed_at IS NULL \
     LIMIT 1";

/// The vendor IDs that the app knows for one provider (section 9.1).
const VENDOR_SESSIONS: &str = "SELECT s.vendor_session_id FROM sessions s \
       JOIN members m ON m.id = s.member_id WHERE m.provider = ?1 \
     UNION \
     SELECT adopt_session FROM members \
       WHERE provider = ?1 AND adopt_session IS NOT NULL AND removed_at IS NULL";

/// The highest `seq` of a `done` delivery of a member. It uses
/// `deliveries_by_recipient`.
pub(super) const LAST_DONE_SEQ: &str =
    "SELECT MAX(seq) FROM deliveries WHERE recipient = ? AND state = ?";

/// The turns of a member before a position (`started_at`, `rowid`), newest
/// first. It uses `turns_by_member`.
pub(super) const TRANSCRIPT_TURNS: &str = "SELECT id, member_id, session_id, trigger, state, \
       input, context_tokens, context_window, input_tokens, output_tokens, started_at, ended_at \
     FROM turns WHERE member_id = ?1 AND (?2 IS NULL OR (started_at, rowid) < (?2, ?3)) \
     ORDER BY started_at DESC, rowid DESC LIMIT ?4";

/// The M3 reads (`docs/design-m3.md`, section 4.2).
impl Store {
    /// The member of each session row with this vendor ID, also an ended one
    /// (D9), or of an active member whose `adopt_session` is this ID. A
    /// session row comes first. A removed member that adopted the ID and has
    /// no session row does not count.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn session_owner(&self, vendor: &SessionId) -> StoreResult<Option<MemberId>> {
        let owner: Option<String> = sqlx::query_scalar(SESSION_OWNER)
            .bind(vendor.as_str())
            .fetch_optional(&self.reader)
            .await?;
        Ok(owner.map(MemberId))
    }

    /// The vendor IDs of each session row of the provider and each
    /// `adopt_session` of an active member of the provider (the session list
    /// filter, section 9.1).
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn vendor_sessions(&self, provider: &ProviderId) -> StoreResult<HashSet<SessionId>> {
        let ids: Vec<String> = sqlx::query_scalar(VENDOR_SESSIONS)
            .bind(provider.as_str())
            .fetch_all(&self.reader)
            .await?;
        Ok(ids.into_iter().map(SessionId).collect())
    }

    /// The highest `seq` of a `done` delivery of the member (the handoff
    /// note, section 8.6). `None` when the member has none.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn last_done_seq(&self, member: &MemberId) -> StoreResult<Option<Seq>> {
        let seq: Option<Seq> = sqlx::query_scalar(LAST_DONE_SEQ)
            .bind(member.as_str())
            .bind(DeliveryState::Done.as_str())
            .fetch_one(&self.reader)
            .await?;
        Ok(seq)
    }

    /// The history of an agent: the last `limit` turns of the member before
    /// the turn `before` (`None`: the newest turns), newest last, each with
    /// its rows in `idx` order. The order is the order of `turns_of`, so the
    /// first turn of a page is the `before` of the page before it, and pages
    /// have no gap. One read transaction.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] when `before` is not a turn of the
    /// member.
    pub async fn transcript(
        &self,
        member: &MemberId,
        before: Option<&TurnId>,
        limit: u32,
    ) -> StoreResult<Vec<(TurnRow, Vec<TurnEventRow>)>> {
        let cursor = match before {
            None => TurnCursor::Newest,
            Some(turn) => TurnCursor::Before(turn.clone()),
        };
        Ok(self
            .turns_from(member, &cursor, limit, 0, None)
            .await?
            .into_iter()
            .map(|page| (page.turn, page.events))
            .collect())
    }
}

/// #459 (`docs/design-agent-view.md`, section 7): the place of a read of
/// [`Store::turns_from`] in the turns of one member.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnCursor {
    /// The newest turns.
    Newest,
    /// The turns before this turn.
    Before(TurnId),
    /// The turns after this turn.
    After(TurnId),
    /// Only this turn.
    At(TurnId),
}

/// #459 (section 7): one turn of [`Store::turns_from`], with its rows. `E`:
/// what [`Store::turns_map`] makes of each row.
#[derive(Debug, Clone, PartialEq)]
pub struct TurnPage<E = TurnEventRow> {
    pub turn: TurnRow,
    /// `true` when this turn is the first turn of its session row.
    pub session_start: bool,
    /// In `idx` order.
    pub events: Vec<E>,
}

/// The columns of a turn row, in the order of `turn_from_row`.
macro_rules! turn_columns {
    () => {
        "id, member_id, session_id, trigger, state, input, context_tokens, context_window, \
         input_tokens, output_tokens, started_at, ended_at"
    };
}

/// The first turns of a member after a position (`started_at`, `rowid`),
/// oldest first. It uses `turns_by_member`.
pub(super) const TURNS_AFTER: &str = concat!(
    "SELECT ",
    turn_columns!(),
    " FROM turns WHERE member_id = ?1 AND (started_at, rowid) > (?2, ?3) \
     ORDER BY started_at, rowid LIMIT ?4"
);

/// One turn of a member. It uses the primary key of `turns`.
const TURN_OF_MEMBER: &str = concat!(
    "SELECT ",
    turn_columns!(),
    " FROM turns WHERE id = ?1 AND member_id = ?2"
);

/// The sort position of one turn of a member. It uses the primary key of
/// `turns`.
pub(super) const TURN_POSITION: &str =
    "SELECT started_at, rowid FROM turns WHERE id = ?1 AND member_id = ?2";

/// The rows of one turn with `?2 <= idx` and, when `?3` is not `NULL`,
/// `idx < ?3`. It uses the primary key of `turn_events`.
pub(super) const TURN_ROWS: &str = "SELECT turn_id, idx, type, payload_json FROM turn_events \
     WHERE turn_id = ?1 AND idx >= ?2 AND (?3 IS NULL OR idx < ?3) ORDER BY idx";

/// The session row of the turn of a member just before a position
/// (`started_at`, `rowid`), in the order of [`TRANSCRIPT_TURNS`]. One seek in
/// `turns_by_member`: the cost does not grow with the history of the member
/// (P2-1 of the review of PR #467).
pub(super) const SESSION_BEFORE: &str = "SELECT session_id FROM turns \
     WHERE member_id = ?1 AND (started_at, rowid) < (?2, ?3) \
     ORDER BY started_at DESC, rowid DESC LIMIT 1";

/// The count of `moderator_control` room events of a room since a time, of
/// one target member when `?4` is not `NULL`. It uses `room_events_by_room`.
pub(super) const CONTROL_COUNT: &str = "SELECT COUNT(*) FROM room_events \
     WHERE room_id = ?1 AND type = ?2 AND created_at >= ?3 \
       AND (?4 IS NULL OR json_extract(payload_json, '$.member') = ?4)";

/// The reads of #459 (`docs/design-agent-view.md`, section 7): the agent
/// window, the bus tool `read_turns` and the guardrail of the control tools.
impl Store {
    /// At most `limit` turns of `member` at the cursor, oldest first, each
    /// with its rows in `idx` order. `Newest` and `Before`: the last `limit`
    /// turns (before the turn). `After`: the first `limit` turns after the
    /// turn. `At`: only that turn. The rows of each turn are those from
    /// `from_idx` and before `to_idx` (each row: `0` and `None`). The order
    /// of [`TRANSCRIPT_TURNS`]. One read transaction.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] when the turn of a cursor is not a
    /// turn of `member`, else a [`StoreError`].
    pub async fn turns_from(
        &self,
        member: &MemberId,
        cursor: &TurnCursor,
        limit: u32,
        from_idx: u32,
        to_idx: Option<u32>,
    ) -> StoreResult<Vec<TurnPage>> {
        self.turns_map(member, cursor, limit, from_idx, to_idx, |row| row)
            .await
    }

    /// #490: [`Store::turns_from`] with `map` on each row as it comes from
    /// the database. A caller that needs only a part of the large rows thus
    /// holds one whole row at a time, not the whole page.
    ///
    /// # Errors
    ///
    /// As [`Store::turns_from`].
    pub async fn turns_map<E>(
        &self,
        member: &MemberId,
        cursor: &TurnCursor,
        limit: u32,
        from_idx: u32,
        to_idx: Option<u32>,
        map: impl Fn(TurnEventRow) -> E,
    ) -> StoreResult<Vec<TurnPage<E>>> {
        let mut tx = self.reader.begin().await?;
        let not_found =
            |turn: &TurnId| StoreError::NotFound(format!("turn {turn} of member {member}"));
        let position = match cursor {
            TurnCursor::Newest | TurnCursor::At(_) => None,
            TurnCursor::Before(turn) | TurnCursor::After(turn) => {
                let position: Option<(UnixMillis, i64)> = sqlx::query_as(TURN_POSITION)
                    .bind(turn.as_str())
                    .bind(member.as_str())
                    .fetch_optional(&mut *tx)
                    .await?;
                Some(position.ok_or_else(|| not_found(turn))?)
            }
        };
        let rows = match cursor {
            TurnCursor::Newest | TurnCursor::Before(_) => {
                sqlx::query(TRANSCRIPT_TURNS)
                    .bind(member.as_str())
                    .bind(position.map(|(started_at, _)| started_at))
                    .bind(position.map(|(_, rowid)| rowid))
                    .bind(i64::from(limit))
                    .fetch_all(&mut *tx)
                    .await?
            }
            TurnCursor::After(_) => {
                let (started_at, rowid) = position.unwrap_or_default();
                sqlx::query(TURNS_AFTER)
                    .bind(member.as_str())
                    .bind(started_at)
                    .bind(rowid)
                    .bind(i64::from(limit))
                    .fetch_all(&mut *tx)
                    .await?
            }
            TurnCursor::At(turn) => {
                let row = sqlx::query(TURN_OF_MEMBER)
                    .bind(turn.as_str())
                    .bind(member.as_str())
                    .fetch_optional(&mut *tx)
                    .await?
                    .ok_or_else(|| not_found(turn))?;
                if limit == 0 { Vec::new() } else { vec![row] }
            }
        };
        let mut turns = rows
            .iter()
            .map(super::supervisor::turn_from_row)
            .collect::<StoreResult<Vec<_>>>()?;
        if matches!(cursor, TurnCursor::Newest | TurnCursor::Before(_)) {
            turns.reverse();
        }
        // A turn starts its session row when the turn before it has another
        // session row, or when no turn comes before it. A member has one
        // session row at a time, so the turns of a session row are
        // contiguous. The turn before the oldest turn of the page is one
        // indexed seek; each other turn compares with the turn before it in
        // the page.
        let mut before: Option<String> = match turns.first() {
            None => None,
            Some(oldest) => {
                let (started_at, rowid): (UnixMillis, i64) = sqlx::query_as(TURN_POSITION)
                    .bind(oldest.id.as_str())
                    .bind(member.as_str())
                    .fetch_one(&mut *tx)
                    .await?;
                sqlx::query_scalar(SESSION_BEFORE)
                    .bind(member.as_str())
                    .bind(started_at)
                    .bind(rowid)
                    .fetch_optional(&mut *tx)
                    .await?
            }
        };
        let mut pages = Vec::with_capacity(turns.len());
        for turn in turns {
            let session_start = before.as_deref() != Some(turn.session.0.as_str());
            before = Some(turn.session.0.clone());
            let mut events = Vec::new();
            let mut rows = sqlx::query(TURN_ROWS)
                .bind(turn.id.as_str())
                .bind(i64::from(from_idx))
                .bind(to_idx.map(i64::from))
                .fetch(&mut *tx);
            while let Some(row) = rows.try_next().await? {
                events.push(map(super::supervisor::turn_event_from_row(&row)?));
            }
            drop(rows);
            pages.push(TurnPage {
                session_start,
                turn,
                events,
            });
        }
        tx.commit().await?;
        Ok(pages)
    }

    /// The count of the `moderator_control` room events of the room (of
    /// `member` when it is given) with `created_at >= since` (the guardrail
    /// of section 6.6).
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn control_count(
        &self,
        room: &RoomId,
        member: Option<&MemberId>,
        since: UnixMillis,
    ) -> StoreResult<u32> {
        let count: i64 = sqlx::query_scalar(CONTROL_COUNT)
            .bind(room.as_str())
            .bind(CONTROL_EVENT)
            .bind(since)
            .bind(member.map(MemberId::as_str))
            .fetch_one(&self.reader)
            .await?;
        u32::try_from(count)
            .map_err(|_| StoreError::Corrupt(format!("room_events: a count of {count}")))
    }
}

/// The `type` of the room event of a control action.
const CONTROL_EVENT: &str = "moderator_control";

/// The timeline part of an export (`docs/design-m4.md`, sections 4.2 and
/// 8.1), as one read transaction saw it. The export writes only the fields
/// of section 8.1: never a token hash, a session ID or `status_json`
/// (`export/`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomExport {
    pub room: Room,
    /// Also the removed members, in join order.
    pub members: Vec<Member>,
    /// In `seq` order.
    pub messages: Vec<Message>,
    /// In `seq` order.
    pub decisions: Vec<RoutingDecision>,
    /// In `id` order.
    pub events: Vec<RoomEvent>,
}

/// One turn of a transcript of an export (section 8.1): the turn row (the
/// member, the trigger, the state, the stored input with no marker, the
/// token counts, the times) and its turn events in `idx` order. The export
/// writes only the fields of section 8.1: never the session row ID.
#[derive(Debug, Clone, PartialEq)]
pub struct TurnExport {
    pub turn: TurnRow,
    pub events: Vec<TurnEventRow>,
}

/// The turns of a room after a position (member join order, turn start
/// time, turn ID), for [`Store::room_transcript_page`]. `?2` to `?5` is the
/// position of the last turn of the page before (all `NULL`: the first
/// page).
const EXPORT_TURNS: &str = "SELECT t.id, t.member_id, t.session_id, t.trigger, t.state, \
       t.input, t.context_tokens, t.context_window, t.input_tokens, t.output_tokens, \
       t.started_at, t.ended_at \
     FROM turns t JOIN members m ON m.id = t.member_id \
     WHERE m.room_id = ?1 \
       AND (?2 IS NULL OR (m.joined_seq, m.rowid, t.started_at, t.id) > (?2, ?3, ?4, ?5)) \
     ORDER BY m.joined_seq, m.rowid, t.started_at, t.id LIMIT ?6";

/// The sort position of one turn of a room ([`EXPORT_TURNS`]).
const EXPORT_TURN_POSITION: &str = "SELECT m.joined_seq, m.rowid, t.started_at, t.id \
     FROM turns t JOIN members m ON m.id = t.member_id WHERE t.id = ?1 AND m.room_id = ?2";

/// The M4 reads (`docs/design-m4.md`, section 4.2): the room export.
impl Store {
    /// The timeline part (section 8.1) in one read transaction: room,
    /// members (no token hash), messages, routing decisions, room events.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] for an unknown room, else a
    /// [`StoreError`].
    pub async fn room_export(&self, room: &RoomId) -> StoreResult<RoomExport> {
        let mut tx = self.reader.begin().await?;
        let row = sqlx::query(ROOM_BY_ID)
            .bind(room.as_str())
            .fetch_optional(&mut *tx)
            .await?;
        let Some(row) = row else {
            return Err(StoreError::NotFound(format!("room {room}")));
        };
        let found = rows::room_from_row(&row)?;
        let members = sqlx::query(MEMBERS_OF_ROOM)
            .bind(room.as_str())
            .fetch_all(&mut *tx)
            .await?
            .iter()
            .map(rows::member_from_row)
            .collect::<StoreResult<Vec<_>>>()?;
        let messages = sqlx::query(concat!(
            "SELECT ",
            message_columns!(),
            " FROM messages m WHERE m.room_id = ? ORDER BY m.seq"
        ))
        .bind(room.as_str())
        .fetch_all(&mut *tx)
        .await?
        .iter()
        .map(rows::message_from_row)
        .collect::<StoreResult<Vec<_>>>()?;
        let decisions = sqlx::query(concat!(
            "SELECT ",
            decision_columns!(),
            " FROM routing_decisions WHERE room_id = ? ORDER BY seq"
        ))
        .bind(room.as_str())
        .fetch_all(&mut *tx)
        .await?
        .iter()
        .map(rows::decision_from_row)
        .collect::<StoreResult<Vec<_>>>()?;
        let events = sqlx::query(concat!(
            "SELECT ",
            room_event_columns!(),
            " FROM room_events WHERE room_id = ? ORDER BY id"
        ))
        .bind(room.as_str())
        .fetch_all(&mut *tx)
        .await?
        .iter()
        .map(rows::room_event_from_row)
        .collect::<StoreResult<Vec<_>>>()?;
        tx.commit().await?;
        Ok(RoomExport {
            room: found,
            members,
            messages,
            decisions,
            events,
        })
    }

    /// The transcripts (decision 5), one page at a time, so that a large
    /// room never sits in memory as a whole. Order: member join order, then
    /// turn start time, then turn ID. `after`: the last turn of the page
    /// before. Each page is its own read: a turn that ends during the export
    /// can be in the file as `running`.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] when `after` is not a turn of a
    /// member of the room, else a [`StoreError`].
    pub async fn room_transcript_page(
        &self,
        room: &RoomId,
        after: Option<&TurnId>,
        limit: u32,
    ) -> StoreResult<Vec<TurnExport>> {
        let mut tx = self.reader.begin().await?;
        let position: Option<(Seq, i64, UnixMillis, String)> =
            match after {
                None => None,
                Some(turn) => {
                    let position = sqlx::query_as(EXPORT_TURN_POSITION)
                        .bind(turn.as_str())
                        .bind(room.as_str())
                        .fetch_optional(&mut *tx)
                        .await?;
                    Some(position.ok_or_else(|| {
                        StoreError::NotFound(format!("turn {turn} of room {room}"))
                    })?)
                }
            };
        let (seq, rowid, started_at, id) = match position {
            Some((seq, rowid, started_at, id)) => {
                (Some(seq), Some(rowid), Some(started_at), Some(id))
            }
            None => (None, None, None, None),
        };
        let turns = sqlx::query(EXPORT_TURNS)
            .bind(room.as_str())
            .bind(seq)
            .bind(rowid)
            .bind(started_at)
            .bind(id)
            .bind(i64::from(limit))
            .fetch_all(&mut *tx)
            .await?
            .iter()
            .map(super::supervisor::turn_from_row)
            .collect::<StoreResult<Vec<_>>>()?;
        let mut page = Vec::with_capacity(turns.len());
        for turn in turns {
            let events = sqlx::query(
                "SELECT turn_id, idx, type, payload_json FROM turn_events \
                 WHERE turn_id = ? ORDER BY idx",
            )
            .bind(turn.id.as_str())
            .fetch_all(&mut *tx)
            .await?
            .iter()
            .map(super::supervisor::turn_event_from_row)
            .collect::<StoreResult<Vec<_>>>()?;
            page.push(TurnExport { turn, events });
        }
        tx.commit().await?;
        Ok(page)
    }
}

/// The query of [`Store::waiting_of`]. "Undecided" is `needs_routing` or
/// `needs_human` with no decision row (`docs/design-m5.md`, section 4.2).
/// It repeats the condition of the partial index `messages_undecided`, as
/// [`NEEDS_HUMAN_COUNT`] does, so SQLite reads only the undecided messages
/// of the room. A test checks the plan.
const WAITING_OF: &str = "SELECT m.seq FROM messages m \
     WHERE m.room_id = ? AND m.from_member = ? \
       AND m.routing_state IN ('needs_routing', 'needs_human') \
       AND NOT EXISTS (SELECT 1 FROM routing_decisions d \
                       WHERE d.room_id = m.room_id AND d.seq = m.seq) \
     ORDER BY m.seq";

/// The query of [`Store::undecided_of`]: as [`WAITING_OF`], for each sender.
const UNDECIDED_OF: &str = concat!(
    "SELECT ",
    message_columns!(),
    " FROM messages m \
     WHERE m.room_id = ? AND m.routing_state IN ('needs_routing', 'needs_human') \
       AND NOT EXISTS (SELECT 1 FROM routing_decisions d \
                       WHERE d.room_id = m.room_id AND d.seq = m.seq) \
     ORDER BY m.seq"
);

/// The query of [`Store::refused_of`]: the messages of a sender with a
/// decision `refuse` at or after a time. It reads the partial index
/// `routing_decisions_refused` (the decisions `refuse` of a room by
/// `decided_at`, issue 2.1) from the time on, and reads the message of each
/// decision by its primary key. So it reads only the refusals of the room in
/// the window, and needs no other bound. A test checks the plan.
///
/// The binds: the room, `since`, the sender.
const REFUSED_OF: &str = concat!(
    "SELECT ",
    message_columns!(),
    " FROM routing_decisions d \
     JOIN messages m ON m.room_id = d.room_id AND m.seq = d.seq \
     WHERE d.room_id = ?1 AND d.action = 'refuse' AND d.decided_at >= ?2 \
       AND m.from_member = ?3 AND m.routing_state = 'dismissed' \
     ORDER BY m.seq"
);

/// The M5 reads (`docs/design-m5.md`, section 8.2). Issue 1.1 wrote
/// `waiting_of`, `undecided_of` and `refused_of`. Issue 0.1b wrote
/// `waiting_count` and `open_session_replace_count`.
impl Store {
    /// The undecided messages of one sender, in seq order (the order rule
    /// and the waiting limit): `needs_routing` or `needs_human` with no
    /// decision row.
    ///
    /// # Errors
    ///
    /// Returns a [`super::StoreError`].
    pub async fn waiting_of(&self, room: &RoomId, sender: &MemberId) -> StoreResult<Vec<Seq>> {
        let seqs: Vec<Seq> = sqlx::query_scalar(WAITING_OF)
            .bind(room.as_str())
            .bind(sender.as_str())
            .fetch_all(&self.reader)
            .await?;
        Ok(seqs)
    }

    /// The undecided messages of a room, in seq order (the set of a
    /// moderator): `needs_routing` or `needs_human` with no decision row.
    ///
    /// # Errors
    ///
    /// Returns a [`super::StoreError`].
    pub async fn undecided_of(&self, room: &RoomId) -> StoreResult<Vec<Message>> {
        let rows = sqlx::query(UNDECIDED_OF)
            .bind(room.as_str())
            .fetch_all(&self.reader)
            .await?;
        rows.iter().map(rows::message_from_row).collect()
    }

    /// The count of messages in `needs_routing` (`RoomSummary.waiting`). It
    /// reads the index `messages_undecided`, as [`Self::needs_human_count`]
    /// does.
    ///
    /// # Errors
    ///
    /// Returns a [`super::StoreError`].
    pub async fn waiting_count(&self, room: &RoomId) -> StoreResult<u32> {
        let count: i64 = sqlx::query_scalar(WAITING_COUNT)
            .bind(room.as_str())
            .fetch_one(&self.reader)
            .await?;
        Ok(rows::count(u64::try_from(count).unwrap_or(0)))
    }

    /// The refused messages of a sender since a time, with their decisions
    /// (the resend rule): each message of `sender` in `room` with a
    /// decision `refuse` whose `decided_at` is `since` or later, in seq
    /// order. A `dismiss` of M2 to M4 is not a refusal. The read uses the
    /// partial index of the refusals ([`REFUSED_OF`]), so it has no other
    /// bound.
    ///
    /// # Errors
    ///
    /// Returns a [`super::StoreError`].
    pub async fn refused_of(
        &self,
        room: &RoomId,
        sender: &MemberId,
        since: UnixMillis,
    ) -> StoreResult<Vec<Message>> {
        let rows = sqlx::query(REFUSED_OF)
            .bind(room.as_str())
            .bind(since)
            .bind(sender.as_str())
            .fetch_all(&self.reader)
            .await?;
        rows.iter().map(rows::message_from_row).collect()
    }

    /// The `replace_count` of the open session row of a member. `None`: no
    /// open session. The hub compares it with `Member.replace_count`
    /// (section 10.2).
    ///
    /// # Errors
    ///
    /// Returns a [`super::StoreError`].
    pub async fn open_session_replace_count(&self, member: &MemberId) -> StoreResult<Option<u32>> {
        let count: Option<i64> = sqlx::query_scalar(
            "SELECT replace_count FROM sessions WHERE member_id = ? AND ended_at IS NULL",
        )
        .bind(member.as_str())
        .fetch_optional(&self.reader)
        .await?;
        Ok(count.map(|count| rows::count(u64::try_from(count).unwrap_or(0))))
    }
}

#[cfg(test)]
mod tests {
    use super::super::hub::testing::{agent, draft, human, open, room, send};
    use super::super::{DATABASE_FILE, InputOutcome, StoreError};
    use super::*;
    use crate::model::{
        InputId, MemberState, MemberStatus, MessageKind, RoomState, Route, RoutingState, TurnId,
    };

    fn seqs(messages: &[Message]) -> Vec<Seq> {
        messages.iter().map(|message| message.seq).collect()
    }

    #[tokio::test]
    async fn room_snapshot_does_not_see_a_commit_between_its_reads() {
        let (_dir, store, mut writer) = open().await;
        let room = room("alpha");
        let (h, a) = (human(&room), agent(&room, "impl"));
        writer
            .create_room(&room, &[h.clone(), a.clone()])
            .await
            .unwrap();
        send(&mut writer, &room, &h, &[&a]).await;

        // A message and a new member status commit after the read of the
        // room and before the other reads. The snapshot is the state before
        // them, in each of its three parts.
        let (reached_tx, reached_rx) = tokio::sync::oneshot::channel();
        let (resume_tx, resume_rx) = tokio::sync::oneshot::channel();
        let hook: SnapshotHook = std::sync::Mutex::new(Some((reached_tx, resume_rx)));
        let running = MemberStatus::new(MemberState::Running);
        let (snapshot, ()) = tokio::join!(
            BETWEEN_SNAPSHOT_READS.scope(hook, store.room_snapshot(&room.id)),
            async {
                reached_rx.await.unwrap();
                send(&mut writer, &room, &h, &[&a]).await;
                writer.set_member_status(&a.id, &running).await.unwrap();
                resume_tx.send(()).unwrap();
            }
        );
        let snapshot = snapshot.unwrap().unwrap();
        assert_ne!(a.status, running);
        assert_eq!(snapshot.room.next_seq, 2);
        assert_eq!(snapshot.members, vec![h.clone(), a.clone()]);
        assert_eq!(snapshot.pending, vec![(a.id.clone(), 1)]);

        // A new snapshot sees the commit, with the queries of the single reads.
        let snapshot = store.room_snapshot(&room.id).await.unwrap().unwrap();
        assert_eq!(
            Some(snapshot.room.clone()),
            store.room(&room.id).await.unwrap()
        );
        assert_eq!(snapshot.room.next_seq, 3);
        assert_eq!(snapshot.members, store.members(&room.id).await.unwrap());
        assert_eq!(snapshot.members[1].status, running);
        assert_eq!(
            snapshot.pending,
            store.pending_counts(&room.id).await.unwrap()
        );
        assert_eq!(snapshot.pending, vec![(a.id.clone(), 2)]);
        assert_eq!(
            store.room_snapshot(&RoomId::from("nothing")).await.unwrap(),
            None
        );
    }

    #[tokio::test]
    async fn messages_reads_after_a_seq_the_last_messages_and_by_sender() {
        let (_dir, store, mut writer) = open().await;
        let room = room("alpha");
        let (h, a, b) = (human(&room), agent(&room, "impl"), agent(&room, "review"));
        writer
            .create_room(&room, &[h.clone(), a.clone(), b.clone()])
            .await
            .unwrap();
        // 1 h, 2 a, 3 b, 4 h, 5 a, 6 b, ...
        for n in 0..12 {
            let from = [&h, &a, &b][n % 3];
            let to = if n % 3 == 0 { &a } else { &h };
            send(&mut writer, &room, from, &[to]).await;
        }
        // A message of another room is never read.
        let other = super::super::hub::testing::room("beta");
        let other_human = human(&other);
        writer
            .create_room(&other, std::slice::from_ref(&other_human))
            .await
            .unwrap();
        writer
            .append_message(&draft(&other, &other_human, &[]), &[])
            .await
            .unwrap();

        let all = store.messages(&room.id, Some(0), 100, None).await.unwrap();
        assert_eq!(seqs(&all), (1..=12).collect::<Vec<_>>());
        assert!(all.iter().all(|message| message.room_id == room.id));

        // `after: Some(n)` gives only `seq > n`, in order, at most `limit`.
        let after = store.messages(&room.id, Some(5), 100, None).await.unwrap();
        assert_eq!(seqs(&after), vec![6, 7, 8, 9, 10, 11, 12]);
        let after = store.messages(&room.id, Some(5), 3, None).await.unwrap();
        assert_eq!(seqs(&after), vec![6, 7, 8]);
        assert_eq!(
            store.messages(&room.id, Some(12), 100, None).await.unwrap(),
            vec![]
        );

        // `after: None` gives the last `limit` messages, in order.
        let last = store.messages(&room.id, None, 4, None).await.unwrap();
        assert_eq!(seqs(&last), vec![9, 10, 11, 12]);
        let last = store.messages(&room.id, None, 100, None).await.unwrap();
        assert_eq!(last, all);
        assert_eq!(
            store.messages(&room.id, None, 0, None).await.unwrap(),
            vec![]
        );

        // The `from` filter, with each form of `after`.
        let by_a = store
            .messages(&room.id, Some(0), 100, Some(&a.id))
            .await
            .unwrap();
        assert_eq!(seqs(&by_a), vec![2, 5, 8, 11]);
        assert!(by_a.iter().all(|message| message.from == a.id));
        let by_a = store
            .messages(&room.id, Some(5), 100, Some(&a.id))
            .await
            .unwrap();
        assert_eq!(seqs(&by_a), vec![8, 11]);
        let by_b = store
            .messages(&room.id, None, 2, Some(&b.id))
            .await
            .unwrap();
        assert_eq!(seqs(&by_b), vec![9, 12]);
    }

    #[tokio::test]
    async fn pending_counts_and_failed_deliveries_read_the_delivery_states() {
        let (_dir, store, mut writer) = open().await;
        let room = room("alpha");
        let (h, a, b) = (human(&room), agent(&room, "impl"), agent(&room, "review"));
        writer
            .create_room(&room, &[h.clone(), a.clone(), b.clone()])
            .await
            .unwrap();
        for _ in 0..3 {
            send(&mut writer, &room, &h, &[&a, &b]).await;
        }
        let mut expected = vec![(a.id.clone(), 3), (b.id.clone(), 3)];
        expected.sort();
        assert_eq!(store.pending_counts(&room.id).await.unwrap(), expected);

        // Fail the deliveries of `a`: three counted retries.
        for attempt in 0..3 {
            let input = InputId::from(format!("in-{attempt}"));
            writer.claim_deliveries(&a.id, &input).await.unwrap();
            writer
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
        }
        assert_eq!(
            store.pending_counts(&room.id).await.unwrap(),
            vec![(b.id.clone(), 3)]
        );
        assert_eq!(
            store.failed_deliveries(&room.id, 1, 3).await.unwrap(),
            vec![(1, a.id.clone()), (2, a.id.clone()), (3, a.id.clone())]
        );
        assert_eq!(
            store.failed_deliveries(&room.id, 2, 2).await.unwrap(),
            vec![(2, a.id.clone())]
        );
        assert_eq!(
            store.failed_deliveries(&room.id, 4, 9).await.unwrap(),
            vec![]
        );
        assert_eq!(
            store
                .failed_deliveries(&RoomId::from("other"), 1, 3)
                .await
                .unwrap(),
            vec![]
        );
    }

    #[tokio::test]
    async fn setting_reads_a_value_of_app_meta() {
        let (_dir, store, _writer) = open().await;
        assert_eq!(store.setting("cli.path.fake").await.unwrap(), None);
        sqlx::query("INSERT INTO app_meta (key, value) VALUES ('cli.path.fake', '/opt/fake')")
            .execute(&store.writer)
            .await
            .unwrap();
        assert_eq!(
            store.setting("cli.path.fake").await.unwrap().as_deref(),
            Some("/opt/fake")
        );
    }

    #[tokio::test]
    async fn the_rows_are_the_same_after_a_drop_of_the_store_and_a_new_open() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DATABASE_FILE);
        let store = Store::open(&path).await.unwrap();
        let mut writer = store.take_hub_writer().unwrap();
        let room = room("alpha");
        let (h, a) = (human(&room), agent(&room, "impl"));
        writer
            .create_room(&room, &[h.clone(), a.clone()])
            .await
            .unwrap();
        send(&mut writer, &room, &h, &[&a]).await;
        send(&mut writer, &room, &a, &[&h]).await;
        writer
            .claim_deliveries(&a.id, &InputId::from("in-1"))
            .await
            .unwrap();
        let status = MemberStatus {
            process_preset: None,
            state: MemberState::Running,
            error: None,
            route: Some(Route::Subscription),
            hold: None,
            context: None,
            queued: None,
        };
        writer.set_member_status(&a.id, &status).await.unwrap();
        let supervisor = store.supervisor();
        let session = supervisor
            .open_session(
                &a.id,
                &crate::model::SessionId::from("v"),
                crate::model::SessionOrigin::Started,
                Route::Subscription,
                0,
            )
            .await
            .unwrap();
        let log = store.process_log();
        let child = log.record_spawning(a.id.as_str(), "marker").await.unwrap();
        log.heartbeat(1_234).await.unwrap();

        let rooms = store.rooms().await.unwrap();
        let members = store.members(&room.id).await.unwrap();
        let messages = store.messages(&room.id, None, 10, None).await.unwrap();
        let in_turn = store.in_turn_deliveries(&a.id).await.unwrap();
        let pending = store.pending_counts(&room.id).await.unwrap();
        let open_session = supervisor.open_session_of(&a.id).await.unwrap();
        let children = log.open_children().await.unwrap();
        assert_eq!(seqs(&messages), vec![1, 2]);
        assert_eq!(in_turn.len(), 1);
        assert_eq!(open_session.as_ref().map(|row| &row.id), Some(&session));

        // A drop with no `close`, as in a crash of the core.
        drop((store, writer, supervisor, log));

        let store = Store::open(&path).await.unwrap();
        let log = store.process_log();
        assert_eq!(store.rooms().await.unwrap(), rooms);
        assert_eq!(store.members(&room.id).await.unwrap(), members);
        assert_eq!(
            store.messages(&room.id, None, 10, None).await.unwrap(),
            messages
        );
        assert_eq!(store.in_turn_deliveries(&a.id).await.unwrap(), in_turn);
        assert_eq!(store.pending_counts(&room.id).await.unwrap(), pending);
        assert_eq!(
            store.supervisor().open_session_of(&a.id).await.unwrap(),
            open_session
        );
        assert_eq!(log.open_children().await.unwrap(), children);
        assert_eq!(children[0].id, child);
        assert_eq!(log.last_heartbeat().await.unwrap(), Some(1_234));
        // The new store has its own hub writer, and `seq` continues.
        let mut writer = store.take_hub_writer().unwrap();
        assert_eq!(send(&mut writer, &room, &h, &[&a]).await, 3);
        store.close().await;
    }

    /// `true` when the result is `StoreError::NotImplemented`.
    fn not_implemented<T>(result: &Result<T, StoreError>) -> bool {
        matches!(result, Err(StoreError::NotImplemented))
    }

    // The variant `NotImplemented` is permanent (`docs/design.md`, section
    // 3.3). This test calls each method of the store API one time and proves
    // that none returns it.
    #[tokio::test]
    async fn no_store_method_returns_not_implemented() {
        use crate::model::{
            EndReason, SessionId, SessionOrigin, StopReason, TurnEventKind, TurnTrigger,
        };
        use crate::store::{NewTurn, TurnUsage};

        let (_dir, store, mut writer) = open().await;
        let room = room("alpha");
        let (h, a) = (human(&room), agent(&room, "impl"));
        let input = InputId::from("in");
        let mut results = vec![
            (
                "create_room",
                not_implemented(&writer.create_room(&room, &[h.clone(), a.clone()]).await),
            ),
            (
                "append_message",
                not_implemented(
                    &writer
                        .append_message(&draft(&room, &h, &[&a]), std::slice::from_ref(&a.id))
                        .await,
                ),
            ),
            (
                "claim_deliveries",
                not_implemented(&writer.claim_deliveries(&a.id, &input).await),
            ),
            (
                "finish_inputs",
                not_implemented(
                    &writer
                        .finish_inputs(&a.id, &[input], None, InputOutcome::Done)
                        .await,
                ),
            ),
            (
                "set_room_state",
                not_implemented(
                    &writer
                        .set_room_state(&room.id, RoomState::Running, None)
                        .await,
                ),
            ),
            (
                "set_member_status",
                not_implemented(&writer.set_member_status(&a.id, &a.status).await),
            ),
            ("recover", not_implemented(&writer.recover().await)),
            ("rooms", not_implemented(&store.rooms().await)),
            ("room", not_implemented(&store.room(&room.id).await)),
            ("members", not_implemented(&store.members(&room.id).await)),
            ("member", not_implemented(&store.member(&a.id).await)),
            (
                "messages",
                not_implemented(&store.messages(&room.id, None, 10, None).await),
            ),
            (
                "deliveries",
                not_implemented(&store.deliveries(&room.id, 1).await),
            ),
            (
                "pending_counts",
                not_implemented(&store.pending_counts(&room.id).await),
            ),
            (
                "in_turn_deliveries",
                not_implemented(&store.in_turn_deliveries(&a.id).await),
            ),
            (
                "failed_deliveries",
                not_implemented(&store.failed_deliveries(&room.id, 1, 1).await),
            ),
            ("setting", not_implemented(&store.setting("key").await)),
        ];

        let supervisor = store.supervisor();
        let session = supervisor
            .open_session(
                &a.id,
                &SessionId::from("v"),
                SessionOrigin::Started,
                Route::Subscription,
                0,
            )
            .await;
        results.push(("open_session", not_implemented(&session)));
        let session = session.unwrap();
        let turn = NewTurn {
            id: TurnId::from("turn"),
            member: a.id.clone(),
            session: session.clone(),
            trigger: TurnTrigger::Delivery,
            input: String::new(),
        };
        results.extend([
            (
                "open_session_of",
                not_implemented(&supervisor.open_session_of(&a.id).await),
            ),
            (
                "begin_turn",
                not_implemented(&supervisor.begin_turn(&turn).await),
            ),
            (
                "append_turn_event",
                not_implemented(
                    &supervisor
                        .append_turn_event(&turn.id, 0, TurnEventKind::Text, &serde_json::json!({}))
                        .await,
                ),
            ),
            (
                "end_turn",
                not_implemented(
                    &supervisor
                        .end_turn(&turn.id, StopReason::Completed, Some(&TurnUsage::default()))
                        .await,
                ),
            ),
            (
                "turns_of",
                not_implemented(&supervisor.turns_of(&a.id).await),
            ),
            (
                "turn_events",
                not_implemented(&supervisor.turn_events(&turn.id).await),
            ),
            (
                "close_open_turns",
                not_implemented(&supervisor.close_open_turns().await),
            ),
            (
                "end_session",
                not_implemented(&supervisor.end_session(&session).await),
            ),
        ]);

        let log = store.process_log();
        let child = log.record_spawning("owner", "marker").await;
        results.push(("record_spawning", not_implemented(&child)));
        let child = child.unwrap();
        results.extend([
            (
                "record_started",
                not_implemented(&log.record_started(&child, 1, 1, 1, "x").await),
            ),
            (
                "record_descendants",
                not_implemented(&log.record_descendants(&child, &[]).await),
            ),
            ("open_children", not_implemented(&log.open_children().await)),
            (
                "record_ended",
                not_implemented(&log.record_ended(&child, EndReason::Exited).await),
            ),
            ("heartbeat", not_implemented(&log.heartbeat(1).await)),
            (
                "last_heartbeat",
                not_implemented(&log.last_heartbeat().await),
            ),
        ]);

        let stubs: Vec<&str> = results
            .iter()
            .filter(|(_, stub)| *stub)
            .map(|(name, _)| *name)
            .collect();
        assert_eq!(stubs, Vec::<&str>::new());
        // 7 methods of `HubWriter`, 10 reads of `Store`, 9 methods of
        // `SupervisorStore` and 7 of `ProcessLog` (design 3.3), each one time.
        let names: std::collections::BTreeSet<&str> =
            results.iter().map(|(name, _)| *name).collect();
        assert_eq!(names.len(), results.len(), "no method is called two times");
        assert_eq!(
            results.len(),
            7 + 10 + 9 + 7,
            "each method of the store API is called"
        );
    }

    #[tokio::test]
    async fn a_message_kind_and_flags_round_trip() {
        let (_dir, store, mut writer) = open().await;
        let room = room("alpha");
        let (h, a) = (human(&room), agent(&room, "impl"));
        writer
            .create_room(&room, &[h.clone(), a.clone()])
            .await
            .unwrap();
        for kind in MessageKind::ALL {
            let mut message = draft(&room, &a, &[]);
            message.kind = *kind;
            message.urgent = true;
            message.depth = 7;
            writer.append_message(&message, &[]).await.unwrap();
        }
        let kinds: Vec<MessageKind> = store
            .messages(&room.id, Some(0), 100, None)
            .await
            .unwrap()
            .into_iter()
            .map(|message| {
                assert!(message.urgent);
                assert_eq!(message.depth, 7);
                message.kind
            })
            .collect();
        assert_eq!(kinds, MessageKind::ALL.to_vec());
    }

    #[tokio::test]
    async fn in_turn_deliveries_returns_only_the_in_turn_deliveries_of_the_member() {
        let (_dir, store, mut writer) = open().await;
        let room = room("alpha");
        let (h, a, b) = (human(&room), agent(&room, "impl"), agent(&room, "review"));
        writer
            .create_room(&room, &[h.clone(), a.clone(), b.clone()])
            .await
            .unwrap();
        // 1: a `done` delivery of `a` is not in the result.
        send(&mut writer, &room, &h, &[&a]).await;
        let done = InputId::from("a-done");
        writer.claim_deliveries(&a.id, &done).await.unwrap();
        writer
            .finish_inputs(&a.id, std::slice::from_ref(&done), None, InputOutcome::Done)
            .await
            .unwrap();
        send(&mut writer, &room, &h, &[&a, &b]).await;
        send(&mut writer, &room, &h, &[&b]).await;
        send(&mut writer, &room, &h, &[&a]).await;
        writer
            .claim_deliveries(&b.id, &InputId::from("b-in"))
            .await
            .unwrap();
        // A pending delivery of `a` is not in the result either.
        assert_eq!(store.in_turn_deliveries(&a.id).await.unwrap(), vec![]);
        writer
            .claim_deliveries(&a.id, &InputId::from("a-in"))
            .await
            .unwrap();
        send(&mut writer, &room, &h, &[&a]).await;

        let for_a = store.in_turn_deliveries(&a.id).await.unwrap();
        let rows: Vec<(Seq, &MemberId, Seq)> = for_a
            .iter()
            .map(|(delivery, message)| (delivery.seq, &delivery.recipient, message.seq))
            .collect();
        assert_eq!(rows, vec![(2, &a.id, 2), (4, &a.id, 4)]);
        let for_b: Vec<Seq> = store
            .in_turn_deliveries(&b.id)
            .await
            .unwrap()
            .iter()
            .map(|(delivery, _)| delivery.seq)
            .collect();
        assert_eq!(for_b, vec![2, 3]);
    }

    #[tokio::test]
    async fn pending_counts_counts_only_the_pending_deliveries_of_the_room() {
        let (_dir, store, mut writer) = open().await;
        let (first, second) = (room("alpha"), room("beta"));
        let (h, a, b) = (
            human(&first),
            agent(&first, "impl"),
            agent(&first, "review"),
        );
        let (h2, c) = (human(&second), agent(&second, "other"));
        writer
            .create_room(&first, &[h.clone(), a.clone(), b.clone()])
            .await
            .unwrap();
        writer
            .create_room(&second, &[h2.clone(), c.clone()])
            .await
            .unwrap();
        // A `done` delivery of `a` is not pending.
        send(&mut writer, &first, &h, &[&a]).await;
        let done = InputId::from("done");
        writer.claim_deliveries(&a.id, &done).await.unwrap();
        writer
            .finish_inputs(&a.id, std::slice::from_ref(&done), None, InputOutcome::Done)
            .await
            .unwrap();
        for _ in 0..2 {
            send(&mut writer, &first, &h, &[&a]).await;
        }
        send(&mut writer, &second, &h2, &[&c]).await;
        // An `in_turn` delivery of `b` is not pending.
        send(&mut writer, &first, &h, &[&b]).await;
        writer
            .claim_deliveries(&b.id, &InputId::from("in"))
            .await
            .unwrap();

        assert_eq!(
            store.pending_counts(&first.id).await.unwrap(),
            vec![(a.id.clone(), 2)]
        );
        assert_eq!(
            store.pending_counts(&second.id).await.unwrap(),
            vec![(c.id.clone(), 1)]
        );
        assert_eq!(
            store.pending_counts(&RoomId::from("none")).await.unwrap(),
            vec![]
        );
    }

    #[tokio::test]
    async fn pending_counts_uses_the_recipient_index_and_reads_no_room_history() {
        let (_dir, store, _writer) = open().await;
        pending_counts_plan_is_good(&store, PENDING_COUNTS_GATE).await;
    }

    async fn pending_counts_plan_is_good(store: &Store, query: &str) {
        let plan: Vec<String> =
            sqlx::query(sqlx::AssertSqlSafe(format!("EXPLAIN QUERY PLAN {query}")))
                .bind("room")
                .bind(DeliveryState::Pending.as_str())
                .fetch_all(&store.reader)
                .await
                .unwrap()
                .iter()
                .map(|row| rows::get_text(row, "detail").unwrap())
                .collect();
        let text = plan.join("\n");
        assert!(
            plan.iter()
                .any(|step| step.contains("deliveries_by_recipient")),
            "{text}"
        );
        assert!(
            plan.iter()
                .any(|step| step.starts_with("SEARCH m USING") && step.contains("room_id=?")),
            "{text}"
        );
        assert!(!plan.iter().any(|step| step.starts_with("SCAN")), "{text}");
    }

    /// The query plan of a query with these parameters.
    async fn plan_of(store: &Store, query: &str, binds: &[&str]) -> Vec<String> {
        let text = format!("EXPLAIN QUERY PLAN {query}");
        let mut plan = sqlx::query(sqlx::AssertSqlSafe(text));
        for bind in binds {
            plan = plan.bind(*bind);
        }
        plan.fetch_all(&store.reader)
            .await
            .unwrap()
            .iter()
            .map(|row| rows::get_text(row, "detail").unwrap())
            .collect()
    }

    #[tokio::test]
    async fn the_m2_reads_use_their_indexes() {
        let (_dir, store, _writer) = open().await;
        for (query, index) in [
            (NEEDS_HUMAN_COUNT, "messages_undecided"),
            (WAITING_COUNT, "messages_undecided"),
            (TURN_SLOTS, "deliveries_in_turn"),
            (TURN_STARTS, "turns_by_member"),
            (RECENT_MESSAGES_OF, "messages_by_sender"),
        ] {
            let plan = plan_of(
                &store,
                query,
                &["x", "y", "0"][..query.matches('?').count()],
            )
            .await;
            let text = plan.join("\n");
            assert!(
                plan.iter().any(|step| step.contains(index)),
                "{query}: {text}"
            );
            assert!(
                !plan.iter().any(|step| step.starts_with("SCAN")),
                "{query}: {text}"
            );
        }
        // The literals of the partial indexes are the texts of the enums.
        assert!(
            NEEDS_HUMAN_COUNT.contains(&format!("'{}'", crate::model::RoutingState::NeedsHuman))
        );
        assert!(TURN_SLOTS.contains(&format!("'{}'", DeliveryState::InTurn)));
    }

    #[tokio::test]
    async fn the_m2_reads_of_the_m1_flows_give_the_rows() {
        let (_dir, store, mut writer) = open().await;
        let room = room("alpha");
        let (h, a) = (human(&room), agent(&room, "impl"));
        writer
            .create_room(&room, &[h.clone(), a.clone()])
            .await
            .unwrap();
        let first = draft(&room, &h, &[&a]);
        writer
            .append_message(&first, std::slice::from_ref(&a.id))
            .await
            .unwrap();
        let mut second = draft(&room, &h, &[]);
        second.routing_state = crate::model::RoutingState::NeedsHuman;
        writer.append_message(&second, &[]).await.unwrap();

        assert_eq!(store.needs_human_count(&room.id).await.unwrap(), 1);
        let recent = store.recent_messages_of(&room.id, &h.id, 0).await.unwrap();
        let mut seqs: Vec<_> = recent.iter().map(|m| m.seq).collect();
        seqs.sort_unstable();
        assert_eq!(seqs, [1, 2]);
        assert!(
            store
                .recent_messages_of(&room.id, &a.id, 0)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(store.turn_slots(&room.id).await.unwrap().is_empty());
        writer
            .claim_deliveries(&a.id, &crate::model::InputId::from("i1"))
            .await
            .unwrap();
        assert_eq!(
            store.turn_slots(&room.id).await.unwrap(),
            std::slice::from_ref(&a.id)
        );
        assert!(store.turn_starts(&a.id, 0).await.unwrap().is_empty());
        assert!(store.decisions(&room.id, 1, 2).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn the_room_reads_keep_the_rooms_apart() {
        let (_dir, store, mut writer) = open().await;
        let mut rooms = Vec::new();
        for name in ["alpha", "beta"] {
            let room = room(name);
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
            rooms.push((room, h, a));
        }
        let (alpha, alpha_human, a) = &rooms[0];
        let (beta, _, b) = &rooms[1];

        // `members`.
        let ids: Vec<MemberId> = store
            .members(&alpha.id)
            .await
            .unwrap()
            .into_iter()
            .map(|member| member.id)
            .collect();
        assert_eq!(ids, vec![alpha_human.id.clone(), a.id.clone()]);
        // `deliveries`: both rooms have `seq` 1.
        let recipients: Vec<MemberId> = store
            .deliveries(&beta.id, 1)
            .await
            .unwrap()
            .into_iter()
            .map(|delivery| delivery.recipient)
            .collect();
        assert_eq!(recipients, vec![b.id.clone()]);
        // `in_turn_deliveries` joins the message of the same room.
        writer
            .claim_deliveries(&a.id, &InputId::from("in"))
            .await
            .unwrap();
        let in_turn = store.in_turn_deliveries(&a.id).await.unwrap();
        assert_eq!(in_turn.len(), 1);
        assert_eq!(in_turn[0].1.room_id, alpha.id);
        assert_eq!(in_turn[0].1.body, "for alpha");
    }

    #[tokio::test]
    async fn rooms_and_members_come_in_their_order() {
        let (_dir, store, mut writer) = open().await;
        // Rooms written in an order that is not the order of creation.
        for (name, created_at) in [("late", 3), ("early", 1), ("middle", 2)] {
            let mut room = room(name);
            room.created_at = created_at;
            writer.create_room(&room, &[]).await.unwrap();
        }
        let names: Vec<String> = store
            .rooms()
            .await
            .unwrap()
            .into_iter()
            .map(|room| room.name)
            .collect();
        assert_eq!(names, vec!["early", "middle", "late"]);

        // Members written in an order that is not the order of joining.
        let extra = super::super::hub::testing::room("members");
        let mut in_extra = Vec::new();
        for (name, joined_seq) in [("third", 9), ("first", 0), ("second", 4)] {
            let mut member = agent(&extra, name);
            member.joined_seq = joined_seq;
            in_extra.push(member);
        }
        writer.create_room(&extra, &in_extra).await.unwrap();
        let names: Vec<String> = store
            .members(&extra.id)
            .await
            .unwrap()
            .into_iter()
            .map(|member| member.name)
            .collect();
        assert_eq!(names, vec!["first", "second", "third"]);
    }

    #[tokio::test]
    async fn failed_deliveries_of_one_message_come_in_the_order_of_the_recipients() {
        let (_dir, store, mut writer) = open().await;
        let room = room("alpha");
        let (h, a, b) = (human(&room), agent(&room, "impl"), agent(&room, "review"));
        writer
            .create_room(&room, &[h.clone(), a.clone(), b.clone()])
            .await
            .unwrap();
        // `b` first, so that the order of the recipients differs from the
        // order of the member IDs.
        writer
            .append_message(&draft(&room, &h, &[&b, &a]), &[b.id.clone(), a.id.clone()])
            .await
            .unwrap();
        for member in [&a, &b] {
            for round in 0..3 {
                let input = InputId::from(format!("{}-{round}", member.name));
                writer.claim_deliveries(&member.id, &input).await.unwrap();
                writer
                    .finish_inputs(
                        &member.id,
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
            store.failed_deliveries(&room.id, 1, 1).await.unwrap(),
            vec![(1, b.id.clone()), (1, a.id.clone())]
        );
    }

    #[tokio::test]
    async fn setting_reads_only_its_own_key() {
        let (_dir, store, _writer) = open().await;
        for (key, value) in [("cli.path.aaa", "/opt/aaa"), ("cli.path.zzz", "/opt/zzz")] {
            sqlx::query("INSERT INTO app_meta (key, value) VALUES (?, ?)")
                .bind(key)
                .bind(value)
                .execute(&store.writer)
                .await
                .unwrap();
        }
        assert_eq!(
            store.setting("cli.path.zzz").await.unwrap().as_deref(),
            Some("/opt/zzz")
        );
        assert_eq!(store.setting("cli.path.none").await.unwrap(), None);
    }

    #[tokio::test]
    async fn the_joined_reads_give_the_attempts_of_the_delivery() {
        let (_dir, store, mut writer) = open().await;
        let room = room("alpha");
        let (h, a) = (human(&room), agent(&room, "impl"));
        writer
            .create_room(&room, &[h.clone(), a.clone()])
            .await
            .unwrap();
        // A depth that differs from each count of attempts below.
        let mut message = draft(&room, &h, &[&a]);
        message.depth = 7;
        writer
            .append_message(&message, std::slice::from_ref(&a.id))
            .await
            .unwrap();
        let first = InputId::from("in-1");
        writer.claim_deliveries(&a.id, &first).await.unwrap();
        writer
            .finish_inputs(
                &a.id,
                std::slice::from_ref(&first),
                None,
                InputOutcome::Retry {
                    count_attempt: true,
                },
            )
            .await
            .unwrap();

        let claimed = writer
            .claim_deliveries(&a.id, &InputId::from("in-2"))
            .await
            .unwrap();
        let stored = store.deliveries(&room.id, 1).await.unwrap();
        assert_eq!(stored[0].attempts, 1);
        assert_eq!(claimed[0].0, stored[0]);
        let in_turn = store.in_turn_deliveries(&a.id).await.unwrap();
        assert_eq!(in_turn[0].0, stored[0]);
        assert_eq!(in_turn[0].1.depth, 7);
    }

    #[tokio::test]
    async fn rows_with_one_sort_key_come_in_the_order_of_insertion() {
        let (_dir, store, mut writer) = open().await;
        // Two rooms with one time, written in an order that is not the order
        // of their names.
        let (zeta, alpha) = (room("zeta"), room("alpha"));
        assert_eq!(zeta.created_at, alpha.created_at);
        // Members with one `joined_seq` (as M1 writes them), written in an
        // order that is not the order of their names or IDs.
        let mut members = vec![
            agent(&zeta, "zed"),
            agent(&zeta, "amy"),
            agent(&zeta, "kim"),
        ];
        let ids = ["member-c", "member-a", "member-b"];
        for (member, id) in members.iter_mut().zip(ids) {
            member.id = MemberId::from(id);
        }
        writer.create_room(&zeta, &members).await.unwrap();
        writer.create_room(&alpha, &[]).await.unwrap();

        let names: Vec<String> = store
            .rooms()
            .await
            .unwrap()
            .into_iter()
            .map(|room| room.name)
            .collect();
        assert_eq!(names, vec!["zeta", "alpha"]);
        let names: Vec<String> = store
            .members(&zeta.id)
            .await
            .unwrap()
            .into_iter()
            .map(|member| member.name)
            .collect();
        assert_eq!(names, vec!["zed", "amy", "kim"]);
    }

    // ----- M2 (`docs/design-m2.md`, section 4.2) -----

    #[tokio::test]
    async fn room_events_read_after_an_id_and_the_last_events_and_keep_each_kind() {
        use crate::model::{CatchUpKind, PauseReason, RoomEventKind};

        let (_dir, store, mut writer) = open().await;
        let (alpha, beta) = (room("alpha"), room("beta"));
        let member = MemberId::from("m");
        writer.create_room(&alpha, &[]).await.unwrap();
        writer.create_room(&beta, &[]).await.unwrap();
        let kinds = vec![
            RoomEventKind::MemberJoined {
                member: member.clone(),
                catch_up: CatchUpKind::LastMessages,
                adopted: false,
            },
            RoomEventKind::MemberLeft {
                member: member.clone(),
            },
            RoomEventKind::Paused {
                reason: PauseReason::TurnBudget,
            },
            RoomEventKind::Resumed,
            RoomEventKind::Closed,
            RoomEventKind::Reopened,
            RoomEventKind::DepthCapped {
                seq: 3,
                depth: 13,
                cap: 12,
            },
            RoomEventKind::Continued { seq: 3 },
            RoomEventKind::TurnLimitHit {
                member: member.clone(),
                limit: 30,
                until: 99,
            },
            RoomEventKind::RoutingEscalated { seq: 4 },
            RoomEventKind::CloseProposed {
                seq: 5,
                by: member.clone(),
            },
            RoomEventKind::CloseDeclined { seq: 5 },
            RoomEventKind::SettingsChanged,
            RoomEventKind::BriefChanged,
        ];
        let mut written = Vec::new();
        for (n, kind) in kinds.iter().enumerate() {
            let at = i64::try_from(n).unwrap();
            written.push(writer.append_room_event(&alpha.id, kind, at).await.unwrap());
            // An event of another room between the events of the room.
            writer
                .append_room_event(&beta.id, &RoomEventKind::Resumed, at)
                .await
                .unwrap();
        }

        let all = store.room_events(&alpha.id, None, 100).await.unwrap();
        assert_eq!(all, written);
        let read: Vec<RoomEventKind> = all.into_iter().map(|event| event.kind).collect();
        assert_eq!(read, kinds);
        let last = store.room_events(&alpha.id, None, 2).await.unwrap();
        assert_eq!(last, written[12..].to_vec());
        let after = store
            .room_events(&alpha.id, Some(written[3].id), 2)
            .await
            .unwrap();
        assert_eq!(after, written[4..6].to_vec());
        let end = written.last().map(|event| event.id);
        assert_eq!(store.room_events(&alpha.id, end, 10).await.unwrap(), vec![]);
        // The page before an event: the last `limit` events before it, in
        // order, of this room only.
        let before = store
            .room_events_before(&alpha.id, written[5].id, 2)
            .await
            .unwrap();
        assert_eq!(before, written[3..5].to_vec());
        let start = store
            .room_events_before(&alpha.id, written[2].id, 10)
            .await
            .unwrap();
        assert_eq!(start, written[..2].to_vec());
        assert_eq!(
            store
                .room_events_before(&alpha.id, written[0].id, 10)
                .await
                .unwrap(),
            vec![]
        );
        // Pages before the first event of a page join it with no gap.
        let mut paged = store.room_events(&alpha.id, None, 4).await.unwrap();
        while let Some(first) = paged.first().map(|event| event.id) {
            let page = store.room_events_before(&alpha.id, first, 4).await.unwrap();
            if page.is_empty() {
                break;
            }
            paged.splice(0..0, page);
        }
        assert_eq!(paged, written);
        assert_eq!(
            store.room_events(&beta.id, None, 100).await.unwrap().len(),
            14
        );
    }

    #[tokio::test]
    async fn undecided_gives_each_needs_routing_message_of_each_room() {
        use crate::model::RoutingState;

        let (_dir, store, mut writer) = open().await;
        let mut expected = Vec::new();
        for name in ["beta", "alpha"] {
            let room = room(name);
            let h = human(&room);
            writer
                .create_room(&room, std::slice::from_ref(&h))
                .await
                .unwrap();
            for state in [
                RoutingState::NeedsRouting,
                RoutingState::NeedsHuman,
                RoutingState::Addressed,
                RoutingState::NeedsRouting,
            ] {
                let mut message = draft(&room, &h, &[]);
                message.routing_state = state;
                let message = writer.append_message(&message, &[]).await.unwrap();
                if state == RoutingState::NeedsRouting {
                    expected.push((room.id.clone(), message.seq, message.created_at));
                }
            }
        }
        expected.sort();
        assert_eq!(store.undecided().await.unwrap(), expected);
    }

    #[tokio::test]
    async fn undecided_reads_only_the_partial_index_of_the_undecided_messages() {
        let (_dir, store, _writer) = open().await;
        let plan = plan_of(&store, UNDECIDED, &[]).await;
        let text = plan.join("\n");
        assert!(
            plan.iter()
                .any(|step| step.contains("USING INDEX messages_undecided")),
            "{text}"
        );
        // A scan of the partial index reads only the undecided messages. A
        // scan of the table, or a sort, is not permitted.
        assert!(
            plan.iter()
                .all(|step| !step.starts_with("SCAN")
                    || step.contains("USING INDEX messages_undecided")),
            "{text}"
        );
        assert!(!text.contains("TEMP B-TREE"), "{text}");
        assert!(UNDECIDED.contains(&format!("'{}'", crate::model::RoutingState::NeedsRouting)));
    }

    #[tokio::test]
    async fn messages_before_gives_the_last_messages_before_a_seq_in_order() {
        let (_dir, store, mut writer) = open().await;
        let alpha = room("alpha");
        // The reader has no delivery of the messages (a late joiner).
        let (h, a, late) = (human(&alpha), agent(&alpha, "impl"), agent(&alpha, "late"));
        writer
            .create_room(&alpha, &[h.clone(), a.clone(), late.clone()])
            .await
            .unwrap();
        for _ in 0..8 {
            send(&mut writer, &alpha, &h, &[&a]).await;
        }
        let before = |seq, count| {
            let store = store.clone();
            let id = alpha.id.clone();
            let reader = late.id.clone();
            async move {
                seqs(
                    &store
                        .messages_before(&id, &reader, seq, count)
                        .await
                        .unwrap(),
                )
            }
        };
        assert_eq!(before(6, 3).await, vec![3, 4, 5]);
        assert_eq!(before(3, 5).await, vec![1, 2]);
        assert_eq!(before(99, 2).await, vec![7, 8]);
        assert_eq!(before(1, 5).await, Vec::<Seq>::new());
        assert_eq!(before(6, 0).await, Vec::<Seq>::new());
    }

    /// The rules of `docs/design-m5.md`, sections 7.4 and 7.5, for the
    /// catch-up: a message of an agent that waits or was refused, and a
    /// decision notice, only for its sender, its addressee (a decision
    /// notice) and the moderator; a message of the human for each reader; and
    /// no message with a live delivery for the reader.
    #[tokio::test]
    async fn messages_before_leaves_out_the_withheld_messages_and_the_live_deliveries() {
        let (_dir, store, mut writer) = open().await;
        let alpha = room("alpha");
        let (h, a, b, late) = (
            human(&alpha),
            agent(&alpha, "a"),
            agent(&alpha, "b"),
            agent(&alpha, "late"),
        );
        let mut lead = agent(&alpha, "lead");
        lead.is_moderator = true;
        let mut gone = agent(&alpha, "gone");
        gone.is_moderator = true;
        gone.removed_at = Some(1);
        writer
            .create_room(
                &alpha,
                &[
                    h.clone(),
                    a.clone(),
                    b.clone(),
                    late.clone(),
                    lead.clone(),
                    gone.clone(),
                ],
            )
            .await
            .unwrap();
        let mut append = async |state: RoutingState,
                                kind: MessageKind,
                                to: &[&Member],
                                recipients: &[&Member]| {
            let mut message = draft(&alpha, &a, to);
            message.routing_state = state;
            message.kind = kind;
            let ids: Vec<MemberId> = recipients.iter().map(|member| member.id.clone()).collect();
            writer.append_message(&message, &ids).await.unwrap().seq
        };
        // 1: waits, with its gate delivery to the moderator.
        let waits = append(
            RoutingState::NeedsRouting,
            MessageKind::Task,
            &[&b],
            &[&lead],
        )
        .await;
        // 2: waits for the human.
        let asks = append(RoutingState::NeedsHuman, MessageKind::Task, &[&b], &[]).await;
        // 3: refused.
        let refused = append(RoutingState::Dismissed, MessageKind::Task, &[&b], &[]).await;
        // 4 to 7: readable for each member.
        let fyi = append(RoutingState::StoredOnly, MessageKind::Fyi, &[&b], &[]).await;
        let to_human = append(RoutingState::Addressed, MessageKind::Result, &[&h], &[]).await;
        let allowed = append(RoutingState::Routed, MessageKind::Task, &[&b], &[]).await;
        let capped = append(RoutingState::Capped, MessageKind::Task, &[&b], &[]).await;
        // 8 and 9: a live delivery for `b`, one pending and one in a turn.
        let pending = send(&mut writer, &alpha, &h, &[&b]).await;
        let in_turn = send(&mut writer, &alpha, &h, &[&b, &late]).await;
        writer
            .claim_deliveries(&b.id, &InputId::from("in-b"))
            .await
            .unwrap();
        // 10: a decision notice of the moderator to `a`.
        let mut message = draft(&alpha, &lead, &[&a]);
        message.kind = MessageKind::Decision;
        message.reply_to = Some(refused);
        let notice = writer.append_message(&message, &[]).await.unwrap().seq;
        // 11 and 12: messages of the human in the states that withhold a
        // message of an agent (M2 forms). The human is never gated.
        let mut human_message = async |state: RoutingState, to: &[&Member]| {
            let mut message = draft(&alpha, &h, to);
            message.routing_state = state;
            writer.append_message(&message, &[]).await.unwrap().seq
        };
        let human_dismissed = human_message(RoutingState::Dismissed, &[&b]).await;
        let human_waits = human_message(RoutingState::NeedsRouting, &[]).await;
        let human = [human_dismissed, human_waits];
        let read = async |reader: &Member| {
            seqs(
                &store
                    .messages_before(&alpha.id, &reader.id, 99, 50)
                    .await
                    .unwrap(),
            )
        };
        let open = [fyi, to_human, allowed, capped];
        // Another agent: no withheld message, and no decision notice to
        // another member. `late` has the live delivery of 9 only as a
        // delivery of its own: it reads 8 and not 9.
        assert_eq!(
            read(&late).await,
            [open.as_slice(), &[pending], &human].concat()
        );
        // `b` has both live deliveries.
        assert_eq!(read(&b).await, [open.as_slice(), &human].concat());
        // The sender reads each of its messages, and the decision notice to
        // it.
        assert_eq!(
            read(&a).await,
            [
                &[waits, asks, refused][..],
                &open,
                &[pending, in_turn, notice],
                &human
            ]
            .concat()
        );
        // The moderator reads each message but its gate delivery.
        assert_eq!(
            read(&lead).await,
            [
                &[asks, refused][..],
                &open,
                &[pending, in_turn, notice],
                &human
            ]
            .concat()
        );
        // A removed moderator is not the moderator.
        assert_eq!(
            read(&gone).await,
            [open.as_slice(), &[pending, in_turn], &human].concat()
        );
        // `count` counts the messages that the reader gets.
        assert_eq!(
            seqs(
                &store
                    .messages_before(&alpha.id, &late.id, 99, 2)
                    .await
                    .unwrap()
            ),
            human
        );
    }

    #[tokio::test]
    async fn recent_messages_of_comes_newest_first_with_seq_as_the_tie_break() {
        let (_dir, store, mut writer) = open().await;
        let alpha = room("alpha");
        let (h, a) = (human(&alpha), agent(&alpha, "impl"));
        writer
            .create_room(&alpha, &[h.clone(), a.clone()])
            .await
            .unwrap();
        // The messages of one sender come in one millisecond or in more.
        for _ in 0..5 {
            send(&mut writer, &alpha, &h, &[&a]).await;
            send(&mut writer, &alpha, &a, &[&h]).await;
        }
        let recent = store.recent_messages_of(&alpha.id, &h.id, 0).await.unwrap();
        assert_eq!(seqs(&recent), vec![9, 7, 5, 3, 1]);
        assert!(
            store
                .recent_messages_of(&alpha.id, &h.id, i64::MAX)
                .await
                .unwrap()
                .is_empty()
        );
        // In one room the rowid order is the `seq` order, so this data cannot
        // show the tie-break of one millisecond. The query text holds it.
        assert!(
            RECENT_MESSAGES_OF.contains("ORDER BY m.created_at DESC, m.seq DESC"),
            "{RECENT_MESSAGES_OF}"
        );
    }

    // `NotImplemented` is permanent. No M2 method of the store returns it.
    #[tokio::test]
    async fn no_m2_store_method_returns_not_implemented() {
        use crate::model::{ContextRevs, NewRoom, RoomEventKind, RoutingState, TemplateId};

        let (_dir, store, mut writer) = open().await;
        let alpha = room("alpha");
        let (h, a) = (human(&alpha), agent(&alpha, "impl"));
        writer
            .create_room(&alpha, &[h.clone(), a.clone()])
            .await
            .unwrap();
        let id = alpha.id.clone();
        let spec = NewRoom {
            full_auto: false,
            name: "t".to_owned(),
            brief: String::new(),
            repo_path: "/work/repo".to_owned(),
            base_branch: None,
            settings: Default::default(),
            agents: Vec::new(),
            moderator: None,
        };
        let template = TemplateId::from("t");
        let s = RoutingState::NeedsHuman;
        let results = [
            not_implemented(&writer.update_room(&id, None, None).await),
            not_implemented(&writer.set_quiet(&id, true).await),
            not_implemented(&writer.set_read_seq(&id, 0).await),
            not_implemented(&writer.add_turn_used(&id).await),
            not_implemented(&writer.set_close_proposal(&id, None).await),
            not_implemented(&writer.add_member(&agent(&alpha, "late")).await),
            not_implemented(&writer.remove_member(&a.id, 1).await),
            not_implemented(&writer.set_seen(&h.id, &ContextRevs::default()).await),
            not_implemented(&writer.release_capped(&id, 1, s, &[], false).await),
            not_implemented(&writer.close_decided(&h.id).await),
            not_implemented(
                &writer
                    .append_room_event(&id, &RoomEventKind::Resumed, 0)
                    .await,
            ),
            not_implemented(&store.decisions(&id, 1, 1).await),
            not_implemented(&store.room_events(&id, None, 1).await),
            not_implemented(&store.undecided().await),
            not_implemented(&store.needs_human_count(&id).await),
            not_implemented(&store.recent_messages_of(&id, &h.id, 0).await),
            not_implemented(&store.turn_slots(&id).await),
            not_implemented(&store.turn_starts(&h.id, 0).await),
            not_implemented(&store.messages_before(&id, &h.id, 1, 1).await),
            not_implemented(&store.templates().await),
            not_implemented(&store.template(&template).await),
            not_implemented(&store.save_template("t", &spec, false).await),
            not_implemented(&store.delete_template(&template).await),
        ];
        assert_eq!(results, [false; 23]);
    }
}

/// The tests of the M3 reads (`docs/design-m3.md`, section 4.2).
#[cfg(test)]
mod m3_tests {
    use serde_json::json;

    use super::super::hub::testing::{agent, human, open, room, send};
    use super::super::{InputOutcome, NewTurn};
    use super::*;
    use crate::model::{InputId, Route, SessionOrigin, SessionRowId, TurnEventKind, TurnTrigger};

    #[tokio::test]
    async fn session_owner_reads_the_session_rows_and_the_adopters_that_are_active() {
        let (_dir, store, mut writer) = open().await;
        let alpha = room("alpha");
        let (a, mut b, mut c) = (agent(&alpha, "a"), agent(&alpha, "b"), agent(&alpha, "c"));
        b.adopt_session = Some(SessionId::from("adopted"));
        c.adopt_session = Some(SessionId::from("dropped"));
        writer
            .create_room(&alpha, &[human(&alpha), a.clone(), b.clone(), c.clone()])
            .await
            .unwrap();
        let supervisor = store.supervisor();
        let row = supervisor
            .open_session(
                &a.id,
                &SessionId::from("ended"),
                SessionOrigin::Started,
                Route::Subscription,
                0,
            )
            .await
            .unwrap();
        supervisor.end_session(&row).await.unwrap();
        writer.remove_member(&c.id, 5).await.unwrap();

        let owner = |id: &str| {
            let store = store.clone();
            let id = SessionId::from(id);
            async move { store.session_owner(&id).await }
        };
        assert_eq!(owner("ended").await.unwrap(), Some(a.id.clone()));
        assert_eq!(owner("adopted").await.unwrap(), Some(b.id.clone()));
        assert_eq!(owner("dropped").await.unwrap(), None);
        assert_eq!(owner("unknown").await.unwrap(), None);
        // A removed member keeps its session rows (D9).
        writer.remove_member(&a.id, 6).await.unwrap();
        assert_eq!(owner("ended").await.unwrap(), Some(a.id.clone()));
    }

    #[tokio::test]
    async fn vendor_sessions_holds_the_session_rows_and_the_adopters_of_the_provider() {
        let (_dir, store, mut writer) = open().await;
        let alpha = room("alpha");
        let (a, mut b, mut c, mut d) = (
            agent(&alpha, "a"),
            agent(&alpha, "b"),
            agent(&alpha, "c"),
            agent(&alpha, "d"),
        );
        b.adopt_session = Some(SessionId::from("adopted"));
        c.adopt_session = Some(SessionId::from("dropped"));
        d.provider = Some(ProviderId::from("other"));
        d.adopt_session = Some(SessionId::from("other adopted"));
        writer
            .create_room(
                &alpha,
                &[human(&alpha), a.clone(), b.clone(), c.clone(), d.clone()],
            )
            .await
            .unwrap();
        let supervisor = store.supervisor();
        for (member, vendor) in [(&a, "row"), (&d, "other row")] {
            supervisor
                .open_session(
                    &member.id,
                    &SessionId::from(vendor),
                    SessionOrigin::Started,
                    Route::Subscription,
                    0,
                )
                .await
                .unwrap();
        }
        writer.remove_member(&c.id, 5).await.unwrap();

        let fake = store
            .vendor_sessions(&ProviderId::from("fake"))
            .await
            .unwrap();
        assert_eq!(
            fake,
            HashSet::from([SessionId::from("row"), SessionId::from("adopted")])
        );
        let other = store
            .vendor_sessions(&ProviderId::from("other"))
            .await
            .unwrap();
        assert_eq!(
            other,
            HashSet::from([
                SessionId::from("other row"),
                SessionId::from("other adopted")
            ])
        );
        assert!(
            store
                .vendor_sessions(&ProviderId::from("none"))
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn last_done_seq_is_the_highest_done_delivery_of_the_member() {
        let (_dir, store, mut writer) = open().await;
        let alpha = room("alpha");
        let (h, a, b) = (human(&alpha), agent(&alpha, "a"), agent(&alpha, "b"));
        writer
            .create_room(&alpha, &[h.clone(), a.clone(), b.clone()])
            .await
            .unwrap();
        assert_eq!(store.last_done_seq(&a.id).await.unwrap(), None);
        send(&mut writer, &alpha, &h, &[&a, &b]).await;
        let second = send(&mut writer, &alpha, &h, &[&a]).await;
        let input = InputId::from("in");
        writer.claim_deliveries(&a.id, &input).await.unwrap();
        writer
            .finish_inputs(&a.id, &[input], None, InputOutcome::Done)
            .await
            .unwrap();
        // A later pending delivery does not count.
        send(&mut writer, &alpha, &h, &[&a]).await;
        assert_eq!(store.last_done_seq(&a.id).await.unwrap(), Some(second));
        assert_eq!(store.last_done_seq(&b.id).await.unwrap(), None);
        assert_eq!(
            store.last_done_seq(&MemberId::from("none")).await.unwrap(),
            None
        );
    }

    /// Writes `count` turns of the member, each with `idx` + 1 events.
    async fn turns(store: &Store, member: &MemberId, session: &SessionRowId, count: usize) {
        let supervisor = store.supervisor();
        for index in 0..count {
            let id = TurnId::new_v7();
            supervisor
                .begin_turn(&NewTurn {
                    id: id.clone(),
                    member: member.clone(),
                    session: session.clone(),
                    trigger: TurnTrigger::Delivery,
                    input: format!("turn {index}"),
                })
                .await
                .unwrap();
            for idx in 0..=index {
                let idx = u32::try_from(idx).unwrap();
                supervisor
                    .append_turn_event(&id, idx, TurnEventKind::Text, &json!({ "idx": idx }))
                    .await
                    .unwrap();
            }
        }
    }

    #[tokio::test]
    async fn transcript_pages_back_with_no_gap_and_no_overlap() {
        // A clock that does not move: each turn has the same `started_at`,
        // so only the `rowid` decides the order.
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_with_clock(
            &dir.path().join(super::super::DATABASE_FILE),
            std::sync::Arc::new(crate::clock::ManualClock::new(1_000)),
        )
        .await
        .unwrap();
        let mut writer = store.take_hub_writer().unwrap();
        let alpha = room("alpha");
        let (a, b) = (agent(&alpha, "a"), agent(&alpha, "b"));
        writer
            .create_room(&alpha, &[human(&alpha), a.clone(), b.clone()])
            .await
            .unwrap();
        let supervisor = store.supervisor();
        let mut sessions = Vec::new();
        for member in [&a, &b] {
            sessions.push(
                supervisor
                    .open_session(
                        &member.id,
                        &SessionId::new_v7(),
                        SessionOrigin::Started,
                        Route::Subscription,
                        0,
                    )
                    .await
                    .unwrap(),
            );
        }
        turns(&store, &a.id, &sessions[0], 5).await;
        turns(&store, &b.id, &sessions[1], 2).await;
        let all = supervisor.turns_of(&a.id).await.unwrap();
        assert!(all.iter().all(|turn| turn.started_at == 1_000));

        let mut pages = Vec::new();
        let mut before: Option<TurnId> = None;
        loop {
            let page = store.transcript(&a.id, before.as_ref(), 2).await.unwrap();
            let Some((first, _)) = page.first() else {
                break;
            };
            before = Some(first.id.clone());
            assert!(page.len() <= 2);
            pages.insert(0, page);
        }
        assert_eq!(pages.len(), 3);
        let read: Vec<(TurnRow, Vec<TurnEventRow>)> = pages.into_iter().flatten().collect();
        let turns: Vec<TurnRow> = read.iter().map(|(turn, _)| turn.clone()).collect();
        assert_eq!(turns, all, "newest last, no gap and no overlap");
        for (turn, events) in &read {
            assert_eq!(events, &supervisor.turn_events(&turn.id).await.unwrap());
        }
        assert_eq!(read[4].1.len(), 5);

        assert!(store.transcript(&a.id, None, 0).await.unwrap().is_empty());
        let newest = store.transcript(&a.id, None, 10).await.unwrap();
        assert_eq!(newest.len(), 5);
        let of_b = supervisor.turns_of(&b.id).await.unwrap();
        for wrong in [TurnId::from("none"), of_b[1].id.clone()] {
            assert!(matches!(
                store.transcript(&a.id, Some(&wrong), 2).await,
                Err(StoreError::NotFound(_))
            ));
        }
    }

    /// The query plan of a query with these parameters.
    async fn plan_of(store: &Store, query: &str, binds: &[&str]) -> Vec<String> {
        let mut plan = sqlx::query(sqlx::AssertSqlSafe(format!("EXPLAIN QUERY PLAN {query}")));
        for bind in binds {
            plan = plan.bind(*bind);
        }
        plan.fetch_all(&store.reader)
            .await
            .unwrap()
            .iter()
            .map(|row| rows::get_text(row, "detail").unwrap())
            .collect()
    }

    #[tokio::test]
    async fn the_m3_reads_use_their_indexes() {
        let (_dir, store, _writer) = open().await;
        for (query, binds, indexes) in [
            (
                SESSION_OWNER,
                &["v"][..],
                &["sessions_by_vendor", "one_adopter"][..],
            ),
            (
                LAST_DONE_SEQ,
                &["m", "done"][..],
                &["deliveries_by_recipient"][..],
            ),
            (
                TRANSCRIPT_TURNS,
                &["m", "1", "1", "10"][..],
                &["turns_by_member"][..],
            ),
        ] {
            let plan = plan_of(&store, query, binds).await;
            let text = plan.join("\n");
            for index in indexes {
                assert!(
                    plan.iter().any(|step| step.contains(index)),
                    "{index}: {text}"
                );
            }
            assert!(
                !plan.iter().any(|step| step.starts_with("SCAN")),
                "{query}: {text}"
            );
        }
    }

    // `NotImplemented` is permanent. No M3 method of the store returns it.
    #[tokio::test]
    async fn no_m3_store_method_returns_not_implemented() {
        use crate::model::{
            AgentSettings, ApprovalId, ApprovalState, ContextRevs, NewApproval, PermissionId,
            PermissionPreset,
        };

        let (_dir, store, mut writer) = open().await;
        let alpha = room("alpha");
        let a = agent(&alpha, "a");
        writer
            .create_room(&alpha, &[human(&alpha), a.clone()])
            .await
            .unwrap();
        let supervisor = store.supervisor();
        let approval = ApprovalId::from("none");
        let new = NewApproval {
            member_id: a.id.clone(),
            room_id: alpha.id.clone(),
            turn_id: None,
            permission_id: PermissionId::from("p"),
            tool: "t".to_owned(),
            input_json: "{}".to_owned(),
            match_key: "{}".to_owned(),
            note: None,
            shell_line: None,
            unsandboxed: false,
        };
        let ni = |error: Option<&StoreError>| matches!(error, Some(StoreError::NotImplemented));
        let results = [
            ni(supervisor.open_approval(&new).await.err().as_ref()),
            ni(supervisor
                .answer_approval(&approval, ApprovalState::Allowed, None, None)
                .await
                .err()
                .as_ref()),
            ni(supervisor.close_approvals(&a.id, None).await.err().as_ref()),
            ni(supervisor.close_all_open_approvals().await.err().as_ref()),
            ni(store.open_approvals().await.err().as_ref()),
            ni(store.approval(&approval).await.err().as_ref()),
            ni(store.approval_rules(&a.id).await.err().as_ref()),
            ni(store.revoke_rule(&approval).await.err().as_ref()),
            ni(store
                .session_owner(&SessionId::from("s"))
                .await
                .err()
                .as_ref()),
            ni(store
                .vendor_sessions(&ProviderId::from("fake"))
                .await
                .err()
                .as_ref()),
            ni(store.last_done_seq(&a.id).await.err().as_ref()),
            ni(store.transcript(&a.id, None, 1).await.err().as_ref()),
            ni(store.agent_defaults().await.err().as_ref()),
            ni(store
                .set_agent_defaults(&Default::default(), PermissionPreset::EditWorktree)
                .await
                .err()
                .as_ref()),
            ni(writer
                .edit_member(&a.id, &AgentSettings::default())
                .await
                .err()
                .as_ref()),
            ni(writer
                .reset_seen(&a.id, &ContextRevs::default())
                .await
                .err()
                .as_ref()),
            ni(writer.measure_compaction(&a.id, 1).await.err().as_ref()),
        ];
        assert_eq!(results, [false; 17]);
    }
}

/// The export reads (`docs/design-m4.md`, section 4.2; issue 4.1).
#[cfg(test)]
mod m4_tests {
    use serde_json::json;

    use super::super::NewTurn;
    use super::super::hub::testing::{agent, human, room, send};
    use super::*;
    use crate::model::{RoomEventKind, Route, SessionOrigin, TurnEventKind, TurnTrigger};

    /// Writes `count` turns of the member in a new session, each with
    /// `index` + 1 events. Returns their IDs.
    async fn turns(store: &Store, member: &MemberId, count: usize) -> Vec<TurnId> {
        let supervisor = store.supervisor();
        let session = supervisor
            .open_session(
                member,
                &SessionId::new_v7(),
                SessionOrigin::Started,
                Route::Subscription,
                0,
            )
            .await
            .unwrap();
        let mut ids = Vec::new();
        for index in 0..count {
            let id = TurnId::new_v7();
            supervisor
                .begin_turn(&NewTurn {
                    id: id.clone(),
                    member: member.clone(),
                    session: session.clone(),
                    trigger: TurnTrigger::Delivery,
                    input: format!("turn {index}"),
                })
                .await
                .unwrap();
            for idx in 0..=index {
                let idx = u32::try_from(idx).unwrap();
                supervisor
                    .append_turn_event(&id, idx, TurnEventKind::Text, &json!({ "idx": idx }))
                    .await
                    .unwrap();
            }
            ids.push(id);
        }
        ids
    }

    async fn store_with_a_still_clock() -> (tempfile::TempDir, Store) {
        // A clock that does not move: each turn has the same `started_at`,
        // so the turn ID decides the order in a member.
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_with_clock(
            &dir.path().join(super::super::DATABASE_FILE),
            std::sync::Arc::new(crate::clock::ManualClock::new(1_000)),
        )
        .await
        .unwrap();
        (dir, store)
    }

    #[tokio::test]
    async fn room_export_reads_each_timeline_part_of_one_room() {
        let (_dir, store) = store_with_a_still_clock().await;
        let mut writer = store.take_hub_writer().unwrap();
        let (alpha, beta) = (room("alpha"), room("beta"));
        let h = human(&alpha);
        let (a, b) = (agent(&alpha, "a"), agent(&alpha, "b"));
        writer
            .create_room(&alpha, &[h.clone(), a.clone(), b.clone()])
            .await
            .unwrap();
        let (other, other_human) = (agent(&beta, "c"), human(&beta));
        writer
            .create_room(&beta, &[other_human.clone(), other.clone()])
            .await
            .unwrap();
        send(&mut writer, &alpha, &h, &[&a]).await;
        send(&mut writer, &alpha, &h, &[&a, &b]).await;
        send(&mut writer, &beta, &other_human, &[&other]).await;
        writer
            .append_room_event(&alpha.id, &RoomEventKind::Closed, 5)
            .await
            .unwrap();
        writer.remove_member(&b.id, 7).await.unwrap();

        let export = store.room_export(&alpha.id).await.unwrap();
        assert_eq!(export.room, store.room(&alpha.id).await.unwrap().unwrap());
        assert_eq!(export.members, store.members(&alpha.id).await.unwrap());
        assert!(
            export
                .members
                .iter()
                .any(|member| member.id == b.id && member.removed_at.is_some())
        );
        assert_eq!(
            export.messages,
            store.messages(&alpha.id, Some(0), 100, None).await.unwrap()
        );
        assert_eq!(export.messages.len(), 2);
        assert_eq!(
            export.events,
            store.room_events(&alpha.id, None, 100).await.unwrap()
        );
        assert!(export.decisions.is_empty());
        assert!(matches!(
            store.room_export(&RoomId::from("none")).await,
            Err(StoreError::NotFound(_))
        ));
    }

    #[tokio::test]
    async fn room_transcript_page_gives_each_turn_of_the_room_one_time_in_order() {
        let (_dir, store) = store_with_a_still_clock().await;
        let mut writer = store.take_hub_writer().unwrap();
        let (alpha, beta) = (room("alpha"), room("beta"));
        let (a, b, c) = (agent(&alpha, "a"), agent(&alpha, "b"), agent(&alpha, "c"));
        // `b` is written first, so it comes first in the join order.
        writer
            .create_room(&alpha, &[human(&alpha), b.clone(), a.clone(), c.clone()])
            .await
            .unwrap();
        let other = agent(&beta, "d");
        writer
            .create_room(&beta, &[human(&beta), other.clone()])
            .await
            .unwrap();
        let mut of_a = turns(&store, &a.id, 3).await;
        let mut of_b = turns(&store, &b.id, 4).await;
        turns(&store, &other.id, 2).await;
        of_a.sort();
        of_b.sort();
        let order: Vec<MemberId> = store
            .members(&alpha.id)
            .await
            .unwrap()
            .into_iter()
            .map(|member| member.id)
            .collect();
        let mut expected = Vec::new();
        for member in &order {
            if *member == a.id {
                expected.extend(of_a.clone());
            } else if *member == b.id {
                expected.extend(of_b.clone());
            }
        }

        let mut read = Vec::new();
        let mut after: Option<TurnId> = None;
        // Bounded: a read that does not move fails here, it does not hang.
        for _ in 0..10 {
            let page = store
                .room_transcript_page(&alpha.id, after.as_ref(), 2)
                .await
                .unwrap();
            assert!(page.len() <= 2);
            let Some(last) = page.last() else {
                break;
            };
            assert_ne!(after.as_ref(), Some(&page[0].turn.id), "the page moves");
            after = Some(last.turn.id.clone());
            read.extend(page);
        }
        let ids: Vec<TurnId> = read.iter().map(|turn| turn.turn.id.clone()).collect();
        assert_eq!(ids, expected, "join order, then the turn order, no gap");
        let supervisor = store.supervisor();
        for turn in &read {
            assert_eq!(
                turn.events,
                supervisor.turn_events(&turn.turn.id).await.unwrap()
            );
        }
        assert_eq!(read.len(), 7);

        // An empty room, and a position that is not a turn of the room.
        assert!(
            store
                .room_transcript_page(&RoomId::from("none"), None, 10)
                .await
                .unwrap()
                .is_empty()
        );
        let of_other = supervisor.turns_of(&other.id).await.unwrap();
        for wrong in [TurnId::from("none"), of_other[0].id.clone()] {
            assert!(matches!(
                store.room_transcript_page(&alpha.id, Some(&wrong), 2).await,
                Err(StoreError::NotFound(_))
            ));
        }
    }
}

/// The tests of the M5 reads of issues 0.1b and 1.1 (`docs/design-m5.md`,
/// sections 4.2, 5.1, 8.2 and 10.2).
#[cfg(test)]
mod m5_tests {
    use super::super::hub::testing::{agent, draft, human, open, room};
    use super::*;
    use crate::model::{DecisionAction, Route, RoutingState, SessionOrigin};

    /// Appends a message of `from` with this routing state and no delivery.
    async fn append(
        writer: &mut super::super::HubWriter,
        room: &Room,
        from: &Member,
        to: &[&Member],
        body: &str,
        state: RoutingState,
    ) -> Seq {
        let mut message = draft(room, from, to);
        message.body = body.to_owned();
        message.routing_state = state;
        writer.append_message(&message, &[]).await.unwrap().seq
    }

    /// A decision row of M2 (`dismiss` or `route`), as a database of an
    /// earlier version holds it (`testing::decide_m2`). The store writes the
    /// M5 actions only with `decide_gate` (issue 2.1), and only
    /// `store/hub.rs` writes the hub tables (`tests/architecture.rs`): the
    /// tests with rows of the action `refuse` are in `tests/hub_gate_post.rs`.
    async fn decide_m2(
        writer: &mut super::super::HubWriter,
        room: &Room,
        seq: Seq,
        by: &Member,
        action: DecisionAction,
        recipients: &[MemberId],
    ) {
        let decision = crate::model::RoutingDecision {
            room_id: room.id.clone(),
            seq,
            decided_by: by.id.clone(),
            action,
            to: recipients.to_vec(),
            note: None,
            decided_at: 1,
            notice_seq: None,
        };
        let state = if action == DecisionAction::Route {
            RoutingState::Routed
        } else {
            RoutingState::Dismissed
        };
        super::super::hub::testing::decide_m2(writer, &decision, recipients, state)
            .await
            .unwrap();
    }

    /// `waiting_of` and `undecided_of` give the messages in `needs_routing`
    /// or `needs_human` with no decision row, in seq order: of one sender,
    /// and of the room. Another state, a decided message and another room
    /// are not in them.
    #[tokio::test]
    async fn waiting_of_and_undecided_of_give_the_undecided_messages_in_seq_order() {
        let (_dir, store, mut writer) = open().await;
        let (alpha, beta) = (room("alpha"), room("beta"));
        let (h, a, b) = (human(&alpha), agent(&alpha, "a"), agent(&alpha, "b"));
        writer
            .create_room(&alpha, &[h.clone(), a.clone(), b.clone()])
            .await
            .unwrap();
        let ob = agent(&beta, "a");
        writer
            .create_room(&beta, &[human(&beta), ob.clone()])
            .await
            .unwrap();
        assert!(store.waiting_of(&alpha.id, &a.id).await.unwrap().is_empty());
        assert!(store.undecided_of(&alpha.id).await.unwrap().is_empty());

        let one = append(
            &mut writer,
            &alpha,
            &a,
            &[&b],
            "one",
            RoutingState::NeedsRouting,
        )
        .await;
        let two = append(
            &mut writer,
            &alpha,
            &b,
            &[&a],
            "two",
            RoutingState::NeedsHuman,
        )
        .await;
        let three = append(
            &mut writer,
            &alpha,
            &a,
            &[&b],
            "three",
            RoutingState::NeedsHuman,
        )
        .await;
        // Not undecided: other states, and a decision row.
        for state in [
            RoutingState::Addressed,
            RoutingState::StoredOnly,
            RoutingState::Capped,
        ] {
            append(&mut writer, &alpha, &a, &[&b], "other", state).await;
        }
        let decided = append(
            &mut writer,
            &alpha,
            &a,
            &[&b],
            "decided",
            RoutingState::NeedsRouting,
        )
        .await;
        decide_m2(
            &mut writer,
            &alpha,
            decided,
            &h,
            DecisionAction::Dismiss,
            &[],
        )
        .await;
        let four = append(
            &mut writer,
            &alpha,
            &a,
            &[],
            "four",
            RoutingState::NeedsRouting,
        )
        .await;
        append(
            &mut writer,
            &beta,
            &ob,
            &[],
            "beta",
            RoutingState::NeedsRouting,
        )
        .await;

        assert_eq!(
            store.waiting_of(&alpha.id, &a.id).await.unwrap(),
            vec![one, three, four]
        );
        assert_eq!(store.waiting_of(&alpha.id, &b.id).await.unwrap(), vec![two]);
        assert!(store.waiting_of(&alpha.id, &h.id).await.unwrap().is_empty());
        // The id of the agent of the other room reads only its own room.
        assert!(
            store
                .waiting_of(&alpha.id, &ob.id)
                .await
                .unwrap()
                .is_empty()
        );
        let undecided = store.undecided_of(&alpha.id).await.unwrap();
        assert_eq!(
            undecided.iter().map(|m| m.seq).collect::<Vec<_>>(),
            vec![one, two, three, four]
        );
        assert_eq!(undecided[0].body, "one");
        assert_eq!(undecided[0].to, vec![b.id.clone()]);
        assert_eq!(undecided[1].routing_state, RoutingState::NeedsHuman);
        assert_eq!(store.undecided_of(&beta.id).await.unwrap().len(), 1);
    }

    /// `refused_of` reads only the action `refuse`: a `dismiss` and a
    /// `route` of M2 are not refusals. The rows of the action `refuse` come
    /// in `tests/hub_gate_post.rs`
    /// (`refused_of_gives_the_refusals_of_a_sender_since_a_time`).
    #[tokio::test]
    async fn refused_of_leaves_out_the_decisions_of_m2() {
        let (_dir, store, mut writer) = open().await;
        let alpha = room("alpha");
        let (h, a, b) = (human(&alpha), agent(&alpha, "a"), agent(&alpha, "b"));
        writer
            .create_room(&alpha, &[h.clone(), a.clone(), b.clone()])
            .await
            .unwrap();
        assert!(
            store
                .refused_of(&alpha.id, &a.id, 0)
                .await
                .unwrap()
                .is_empty()
        );
        let dismissed = append(
            &mut writer,
            &alpha,
            &a,
            &[],
            "x",
            RoutingState::NeedsRouting,
        )
        .await;
        decide_m2(
            &mut writer,
            &alpha,
            dismissed,
            &h,
            DecisionAction::Dismiss,
            &[],
        )
        .await;
        let routed = append(&mut writer, &alpha, &a, &[], "x", RoutingState::NeedsHuman).await;
        decide_m2(
            &mut writer,
            &alpha,
            routed,
            &h,
            DecisionAction::Route,
            std::slice::from_ref(&b.id),
        )
        .await;
        assert!(
            store
                .refused_of(&alpha.id, &a.id, 0)
                .await
                .unwrap()
                .is_empty()
        );
    }

    /// The three reads of issue 1.1 use an index of their room and read no
    /// table from its start.
    #[tokio::test]
    async fn the_m5_reads_of_the_gate_use_their_indexes() {
        let (_dir, store, _writer) = open().await;
        for (query, binds, index) in [
            (WAITING_OF, &["x", "y"][..], "messages_undecided"),
            (UNDECIDED_OF, &["x"][..], "messages_undecided"),
            (
                REFUSED_OF,
                &["x", "0", "y"][..],
                "routing_decisions_refused",
            ),
        ] {
            let text = format!("EXPLAIN QUERY PLAN {query}");
            let mut plan = sqlx::query(sqlx::AssertSqlSafe(text));
            for bind in binds {
                plan = plan.bind(*bind);
            }
            let plan: Vec<String> = plan
                .fetch_all(&store.reader)
                .await
                .unwrap()
                .iter()
                .map(|row| rows::get_text(row, "detail").unwrap())
                .collect();
            let text = plan.join("\n");
            assert!(
                plan.iter().any(|step| step.contains(index)),
                "{query}: {text}"
            );
            assert!(
                !plan.iter().any(|step| step.starts_with("SCAN")),
                "{query}: {text}"
            );
        }
    }

    /// `waiting_count` counts the messages of the room in `needs_routing`,
    /// not the ones in `needs_human` and not the ones of another room.
    #[tokio::test]
    async fn waiting_count_counts_the_messages_in_needs_routing() {
        let (_dir, store, mut writer) = open().await;
        let (alpha, beta) = (room("alpha"), room("beta"));
        let (h, a) = (human(&alpha), agent(&alpha, "a"));
        writer
            .create_room(&alpha, &[h.clone(), a.clone()])
            .await
            .unwrap();
        let hb = human(&beta);
        writer
            .create_room(&beta, std::slice::from_ref(&hb))
            .await
            .unwrap();
        assert_eq!(store.waiting_count(&alpha.id).await.unwrap(), 0);
        for state in [
            RoutingState::NeedsRouting,
            RoutingState::NeedsRouting,
            RoutingState::NeedsHuman,
        ] {
            let mut message = draft(&alpha, &a, &[]);
            message.routing_state = state;
            writer.append_message(&message, &[]).await.unwrap();
        }
        let mut other = draft(&beta, &hb, &[]);
        other.routing_state = RoutingState::NeedsRouting;
        writer.append_message(&other, &[]).await.unwrap();
        let plain = draft(&alpha, &h, &[&a]);
        writer
            .append_message(&plain, std::slice::from_ref(&a.id))
            .await
            .unwrap();
        assert_eq!(store.waiting_count(&alpha.id).await.unwrap(), 2);
        assert_eq!(store.waiting_count(&beta.id).await.unwrap(), 1);
    }

    /// `open_session_replace_count` reads the count of the open row only.
    #[tokio::test]
    async fn open_session_replace_count_reads_the_open_row() {
        let (_dir, store, mut writer) = open().await;
        let alpha = room("alpha");
        let a = agent(&alpha, "a");
        writer
            .create_room(&alpha, &[human(&alpha), a.clone()])
            .await
            .unwrap();
        assert_eq!(store.open_session_replace_count(&a.id).await.unwrap(), None);
        let supervisor = store.supervisor();
        let first = supervisor
            .open_session(
                &a.id,
                &SessionId::new_v7(),
                SessionOrigin::Started,
                Route::Subscription,
                0,
            )
            .await
            .unwrap();
        assert_eq!(
            store.open_session_replace_count(&a.id).await.unwrap(),
            Some(0)
        );
        supervisor.end_session(&first).await.unwrap();
        assert_eq!(store.open_session_replace_count(&a.id).await.unwrap(), None);
        supervisor
            .open_session(
                &a.id,
                &SessionId::new_v7(),
                SessionOrigin::Started,
                Route::Subscription,
                3,
            )
            .await
            .unwrap();
        assert_eq!(
            store.open_session_replace_count(&a.id).await.unwrap(),
            Some(3)
        );
    }
}

/// #459 (`docs/design-agent-view.md`, sections 7 and 11): `turns_from` and
/// `control_count`.
#[cfg(test)]
mod agent_view_tests {
    use serde_json::json;

    use super::super::NewTurn;
    use super::super::hub::testing::{agent, human, open, room};
    use super::*;
    use crate::model::{
        ControlKind, RoomEventKind, Route, SessionOrigin, SessionRowId, TurnEventKind, TurnTrigger,
    };

    /// Writes `count` turns of the member in the session row, each with
    /// three rows (`idx` 0, 1 and 2). Returns their IDs, oldest first.
    async fn turns(
        store: &Store,
        member: &MemberId,
        session: &SessionRowId,
        count: usize,
    ) -> Vec<TurnId> {
        let supervisor = store.supervisor();
        let mut ids = Vec::new();
        for index in 0..count {
            let id = TurnId::new_v7();
            supervisor
                .begin_turn(&NewTurn {
                    id: id.clone(),
                    member: member.clone(),
                    session: session.clone(),
                    trigger: TurnTrigger::Delivery,
                    input: format!("turn {index}"),
                })
                .await
                .unwrap();
            for idx in 0..3 {
                supervisor
                    .append_turn_event(&id, idx, TurnEventKind::Text, &json!({ "idx": idx }))
                    .await
                    .unwrap();
            }
            ids.push(id);
        }
        ids
    }

    async fn session(store: &Store, member: &MemberId) -> SessionRowId {
        store
            .supervisor()
            .open_session(
                member,
                &SessionId::new_v7(),
                SessionOrigin::Started,
                Route::Subscription,
                0,
            )
            .await
            .unwrap()
    }

    /// The member `a` with two session rows (three turns, then two), and the
    /// member `b` with one turn. Each turn has the same `started_at`, so
    /// only the `rowid` decides the order.
    struct Turns {
        _dir: tempfile::TempDir,
        store: Store,
        a: MemberId,
        /// The turns of `a`, oldest first.
        ids: Vec<TurnId>,
        /// The turn of `b`.
        of_b: TurnId,
        /// The open session row of `a`.
        open: SessionRowId,
    }

    async fn two_sessions() -> Turns {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_with_clock(
            &dir.path().join(super::super::DATABASE_FILE),
            std::sync::Arc::new(crate::clock::ManualClock::new(1_000)),
        )
        .await
        .unwrap();
        let mut writer = store.take_hub_writer().unwrap();
        let alpha = room("alpha");
        let (a, b) = (agent(&alpha, "a"), agent(&alpha, "b"));
        writer
            .create_room(&alpha, &[human(&alpha), a.clone(), b.clone()])
            .await
            .unwrap();
        let first = session(&store, &a.id).await;
        let mut ids = turns(&store, &a.id, &first, 3).await;
        store.supervisor().end_session(&first).await.unwrap();
        let second = session(&store, &a.id).await;
        ids.extend(turns(&store, &a.id, &second, 2).await);
        let of_b = session(&store, &b.id).await;
        let of_b = turns(&store, &b.id, &of_b, 1).await.remove(0);
        Turns {
            _dir: dir,
            store,
            a: a.id,
            ids,
            of_b,
            open: second,
        }
    }

    fn ids(pages: &[TurnPage]) -> Vec<TurnId> {
        pages.iter().map(|page| page.turn.id.clone()).collect()
    }

    fn starts(pages: &[TurnPage]) -> Vec<bool> {
        pages.iter().map(|page| page.session_start).collect()
    }

    fn idxs(page: &TurnPage) -> Vec<u32> {
        page.events.iter().map(|event| event.idx).collect()
    }

    #[tokio::test]
    async fn turns_from_newest_and_before_page_back_with_no_gap_and_no_repeat() {
        let t = two_sessions().await;
        let newest = t
            .store
            .turns_from(&t.a, &TurnCursor::Newest, 2, 0, None)
            .await
            .unwrap();
        assert_eq!(ids(&newest), t.ids[3..].to_vec(), "oldest first");
        assert_eq!(starts(&newest), [true, false]);
        assert!(newest.iter().all(|page| idxs(page) == [0, 1, 2]));

        let mut read: Vec<TurnPage> = Vec::new();
        let mut cursor = TurnCursor::Newest;
        loop {
            let page = t.store.turns_from(&t.a, &cursor, 2, 0, None).await.unwrap();
            let Some(first) = page.first() else {
                break;
            };
            cursor = TurnCursor::Before(first.turn.id.clone());
            read.splice(0..0, page);
        }
        assert_eq!(ids(&read), t.ids);
        // The first turn of each session row, also when a page starts in
        // the middle of a session row.
        assert_eq!(starts(&read), [true, false, false, true, false]);
        let rows = t.store.supervisor().turns_of(&t.a).await.unwrap();
        assert_eq!(
            read.iter()
                .map(|page| page.turn.clone())
                .collect::<Vec<_>>(),
            rows
        );
        let middle = t
            .store
            .turns_from(&t.a, &TurnCursor::Before(t.ids[2].clone()), 1, 0, None)
            .await
            .unwrap();
        assert_eq!(ids(&middle), [t.ids[1].clone()]);
        assert_eq!(starts(&middle), [false]);
    }

    #[tokio::test]
    async fn turns_from_after_pages_forward_with_no_gap_and_no_repeat() {
        let t = two_sessions().await;
        let mut read = Vec::new();
        let mut cursor = TurnCursor::After(t.ids[0].clone());
        loop {
            let page = t.store.turns_from(&t.a, &cursor, 2, 0, None).await.unwrap();
            let Some(last) = page.last() else {
                break;
            };
            assert!(page.len() <= 2);
            cursor = TurnCursor::After(last.turn.id.clone());
            read.extend(page);
        }
        assert_eq!(ids(&read), t.ids[1..].to_vec());
        assert_eq!(starts(&read), [false, false, true, false]);
        let last = TurnCursor::After(t.ids[4].clone());
        assert!(
            t.store
                .turns_from(&t.a, &last, 5, 0, None)
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn turns_from_at_gives_one_turn_with_the_rows_of_the_range() {
        let t = two_sessions().await;
        let at = |turn: &TurnId| TurnCursor::At(turn.clone());
        let read = |from: u32, to: Option<u32>| {
            let store = t.store.clone();
            let (member, cursor) = (t.a.clone(), at(&t.ids[3]));
            async move {
                store
                    .turns_from(&member, &cursor, 20, from, to)
                    .await
                    .unwrap()
            }
        };
        let all = read(0, None).await;
        assert_eq!(ids(&all), [t.ids[3].clone()]);
        assert_eq!(starts(&all), [true]);
        assert_eq!(idxs(&all[0]), [0, 1, 2]);
        assert_eq!(idxs(&read(1, None).await[0]), [1, 2]);
        assert_eq!(idxs(&read(1, Some(2)).await[0]), [1]);
        assert_eq!(idxs(&read(0, Some(1)).await[0]), [0]);
        assert!(idxs(&read(3, None).await[0]).is_empty());
        assert!(idxs(&read(2, Some(2)).await[0]).is_empty());
        // The range applies to each turn of each cursor.
        let newest = t
            .store
            .turns_from(&t.a, &TurnCursor::Newest, 2, 2, None)
            .await
            .unwrap();
        assert!(newest.iter().all(|page| idxs(page) == [2]));
        let second = t
            .store
            .turns_from(&t.a, &at(&t.ids[1]), 1, 0, None)
            .await
            .unwrap();
        assert_eq!(starts(&second), [false]);
    }

    #[tokio::test]
    async fn turns_from_refuses_a_turn_of_another_member_and_a_limit_of_zero_reads_nothing() {
        let t = two_sessions().await;
        for turn in [TurnId::from("none"), t.of_b.clone()] {
            for cursor in [
                TurnCursor::Before(turn.clone()),
                TurnCursor::After(turn.clone()),
                TurnCursor::At(turn.clone()),
            ] {
                assert!(
                    matches!(
                        t.store.turns_from(&t.a, &cursor, 2, 0, None).await,
                        Err(StoreError::NotFound(_))
                    ),
                    "{cursor:?}"
                );
            }
        }
        for cursor in [
            TurnCursor::Newest,
            TurnCursor::Before(t.ids[4].clone()),
            TurnCursor::After(t.ids[0].clone()),
            TurnCursor::At(t.ids[0].clone()),
        ] {
            assert!(
                t.store
                    .turns_from(&t.a, &cursor, 0, 0, None)
                    .await
                    .unwrap()
                    .is_empty(),
                "{cursor:?}"
            );
        }
        // A member with no turn.
        assert!(
            t.store
                .turns_from(&MemberId::from("nobody"), &TurnCursor::Newest, 5, 0, None)
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn transcript_reads_the_pages_of_turns_from() {
        let t = two_sessions().await;
        let page = t.store.transcript(&t.a, Some(&t.ids[3]), 2).await.unwrap();
        let expected = t
            .store
            .turns_from(&t.a, &TurnCursor::Before(t.ids[3].clone()), 2, 0, None)
            .await
            .unwrap();
        assert_eq!(
            page,
            expected
                .into_iter()
                .map(|page| (page.turn, page.events))
                .collect::<Vec<_>>()
        );
    }

    fn control(member: &MemberId, by: &MemberId) -> RoomEventKind {
        RoomEventKind::ModeratorControl {
            member: member.clone(),
            by: by.clone(),
            action: ControlKind::Compact,
            keep: false,
        }
    }

    #[tokio::test]
    async fn control_count_counts_the_control_events_of_the_room_and_of_one_member_since_a_time() {
        let (_dir, store, mut writer) = open().await;
        let (alpha, beta) = (room("alpha"), room("beta"));
        let (a, b, lead) = (
            agent(&alpha, "a"),
            agent(&alpha, "b"),
            agent(&alpha, "lead"),
        );
        let other = agent(&beta, "a");
        writer
            .create_room(&alpha, &[human(&alpha), a.clone(), b.clone(), lead.clone()])
            .await
            .unwrap();
        writer
            .create_room(&beta, &[human(&beta), other.clone()])
            .await
            .unwrap();
        // The text of the type is the tag of the event.
        assert_eq!(control(&a.id, &lead.id).type_str(), CONTROL_EVENT);
        for (room, kind, at) in [
            (&alpha.id, control(&a.id, &lead.id), 1_000),
            (&alpha.id, control(&a.id, &lead.id), 2_000),
            (&alpha.id, control(&b.id, &lead.id), 2_000),
            (&alpha.id, control(&a.id, &lead.id), 3_000),
            // Another kind of event about the member, and the event of
            // another room, do not count.
            (
                &alpha.id,
                RoomEventKind::MemberEdited {
                    member: a.id.clone(),
                },
                3_000,
            ),
            (&beta.id, control(&other.id, &lead.id), 3_000),
        ] {
            writer.append_room_event(room, &kind, at).await.unwrap();
        }
        let count = |member: Option<&MemberId>, since: UnixMillis| {
            let (store, room, member) = (store.clone(), alpha.id.clone(), member.cloned());
            async move {
                store
                    .control_count(&room, member.as_ref(), since)
                    .await
                    .unwrap()
            }
        };
        assert_eq!(count(None, 0).await, 4);
        assert_eq!(count(Some(&a.id), 0).await, 3);
        assert_eq!(count(Some(&b.id), 0).await, 1);
        assert_eq!(count(Some(&lead.id), 0).await, 0, "`by` is not the target");
        // The edge of the hour: an event at `since` counts, an event before
        // it does not.
        assert_eq!(count(None, 2_000).await, 3);
        assert_eq!(count(Some(&a.id), 2_000).await, 2);
        assert_eq!(count(None, 2_001).await, 1);
        assert_eq!(count(None, 3_001).await, 0);
        assert_eq!(store.control_count(&beta.id, None, 0).await.unwrap(), 1);
    }

    #[tokio::test]
    async fn the_reads_of_the_agent_view_use_their_indexes() {
        let (_dir, store, _writer) = open().await;
        for (query, binds, indexes) in [
            (
                TURNS_AFTER,
                &["m", "1", "1", "10"][..],
                &["turns_by_member"][..],
            ),
            (
                SESSION_BEFORE,
                &["m", "1", "1"][..],
                // A seek on the member and the position, not a walk of the
                // history of the member from its first turn.
                &["turns_by_member (member_id=? AND started_at<"][..],
            ),
            (
                TURN_POSITION,
                &["t", "m"][..],
                &["sqlite_autoindex_turns_1"][..],
            ),
            (TURN_ROWS, &["t", "0", "4"][..], &["turn_events"][..]),
            (
                CONTROL_COUNT,
                &["r", "moderator_control", "0", "m"][..],
                &["room_events_by_room"][..],
            ),
        ] {
            let mut plan = sqlx::query(sqlx::AssertSqlSafe(format!("EXPLAIN QUERY PLAN {query}")));
            for bind in binds {
                plan = plan.bind(*bind);
            }
            let plan: Vec<String> = plan
                .fetch_all(&store.reader)
                .await
                .unwrap()
                .iter()
                .map(|row| rows::get_text(row, "detail").unwrap())
                .collect();
            let text = plan.join("\n");
            for index in indexes {
                assert!(
                    plan.iter().any(|step| step.contains(index)),
                    "{index}: {text}"
                );
            }
            assert!(
                !plan.iter().any(|step| step.starts_with("SCAN")),
                "{query}: {text}"
            );
            // The order comes from the index, with no sort step.
            assert!(
                !plan.iter().any(|step| step.contains("TEMP B-TREE")),
                "{query}: {text}"
            );
        }
    }

    /// P2-1 of the review of PR #467: `session_start` of each turn of a
    /// member with four session rows (3, 2, 1 and 2 turns) is the same for
    /// each cursor and each page size, also at the edge of a page.
    #[tokio::test]
    async fn session_start_is_the_same_on_each_page_of_four_session_rows() {
        let t = two_sessions().await;
        let mut ids = t.ids.clone();
        let mut open = t.open.clone();
        for count in [1, 2] {
            t.store.supervisor().end_session(&open).await.unwrap();
            open = session(&t.store, &t.a).await;
            ids.extend(turns(&t.store, &t.a, &open, count).await);
        }
        let expected = [true, false, false, true, false, true, true, false];
        assert_eq!(ids.len(), expected.len());
        for limit in 1..=8u32 {
            let size = usize::try_from(limit).unwrap();
            // Newest, then Before, page by page back to the oldest turn.
            let mut seen: Vec<(TurnId, bool)> = Vec::new();
            let mut cursor = TurnCursor::Newest;
            loop {
                let page = t
                    .store
                    .turns_from(&t.a, &cursor, limit, 0, None)
                    .await
                    .unwrap();
                let Some(first) = page.first() else { break };
                cursor = TurnCursor::Before(first.turn.id.clone());
                let mut part: Vec<(TurnId, bool)> = page
                    .iter()
                    .map(|page| (page.turn.id.clone(), page.session_start))
                    .collect();
                part.extend(seen);
                seen = part;
            }
            assert_eq!(
                seen.iter().map(|(id, _)| id.clone()).collect::<Vec<_>>(),
                ids
            );
            assert_eq!(
                seen.iter().map(|(_, start)| *start).collect::<Vec<_>>(),
                expected,
                "Before, {limit}"
            );
            // After, page by page forward from each turn.
            for (at, id) in ids.iter().enumerate() {
                let page = t
                    .store
                    .turns_from(&t.a, &TurnCursor::After(id.clone()), limit, 0, None)
                    .await
                    .unwrap();
                let end = (at + 1 + size).min(ids.len());
                assert_eq!(starts(&page), expected[at + 1..end], "After {at}, {limit}");
            }
        }
        // At: one turn alone.
        for (at, id) in ids.iter().enumerate() {
            let page = t
                .store
                .turns_from(&t.a, &TurnCursor::At(id.clone()), 1, 0, None)
                .await
                .unwrap();
            assert_eq!(starts(&page), [expected[at]], "At {at}");
        }
    }
}
