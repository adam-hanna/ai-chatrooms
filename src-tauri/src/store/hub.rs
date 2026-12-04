//! `HubWriter`: each write to `rooms`, `members`, `messages` and `deliveries`
//! (`docs/design.md`, sections 3.2 and 3.3).
//!
//! No other file of the crate writes to these four tables
//! (`tests/architecture.rs` checks it). `HubWriter` is not `Clone`, and each
//! method takes `&mut self`: only the hub task holds it.
//!
//! Stub of wave 0 (#56). Issue #57 writes the bodies.

use sqlx::SqlitePool;

use super::{StoreError, StoreResult};
use crate::model::{
    Delivery, InputId, Member, MemberId, MemberStatus, Message, MessageKind, Room, RoomId,
    RoomState, RoutingState, Seq, TurnId,
};

/// The writer of the hub tables. [`super::Store::take_hub_writer`] gives it
/// one time.
#[derive(Debug)]
pub struct HubWriter {
    #[allow(dead_code, reason = "Issue #57 writes the bodies.")]
    writer: SqlitePool,
    #[allow(dead_code, reason = "Issue #57 writes the bodies.")]
    reader: SqlitePool,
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

impl HubWriter {
    pub(super) fn new(writer: SqlitePool, reader: SqlitePool) -> Self {
        Self { writer, reader }
    }

    /// Startup. Each delivery in `in_turn` goes to `pending` with
    /// `attempts + 1`, or to `failed` at `MAX_DELIVERY_ATTEMPTS`. Each agent
    /// member of a room that is not closed gets the state `starting`.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn recover(&mut self) -> StoreResult<RecoveryReport> {
        Err(StoreError::NotImplemented)
    }

    /// Writes a new room with its members, in one transaction.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Conflict`] when a room has the same name.
    pub async fn create_room(&mut self, _room: &Room, _members: &[Member]) -> StoreResult<()> {
        Err(StoreError::NotImplemented)
    }

    /// Reads and increments `rooms.next_seq`, inserts the message and one
    /// `pending` delivery for each recipient. One transaction.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`]. Then `next_seq` does not change.
    pub async fn append_message(
        &mut self,
        _draft: &NewMessage,
        _recipients: &[MemberId],
    ) -> StoreResult<Message> {
        Err(StoreError::NotImplemented)
    }

    /// Sets each `pending` delivery of the member to `in_turn` with this
    /// input. Returns the deliveries with their messages, in `seq` order.
    /// Returns nothing when the room is not `running`.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn claim_deliveries(
        &mut self,
        _member: &MemberId,
        _input: &InputId,
    ) -> StoreResult<Vec<(Delivery, Message)>> {
        Err(StoreError::NotImplemented)
    }

    /// Applies the outcome to each delivery of the member that these inputs
    /// carry. Returns the changed deliveries.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn finish_inputs(
        &mut self,
        _member: &MemberId,
        _inputs: &[InputId],
        _turn: Option<&TurnId>,
        _outcome: InputOutcome,
    ) -> StoreResult<Vec<Delivery>> {
        Err(StoreError::NotImplemented)
    }

    /// Writes the state of a room. M1 has no command for it: the tests of the
    /// hub use it to close a room (routing rule 1). M2 pauses and closes rooms.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] when the room does not exist.
    pub async fn set_room_state(&mut self, _room: &RoomId, _state: RoomState) -> StoreResult<()> {
        Err(StoreError::NotImplemented)
    }

    /// Writes the state, the error and the route of a member.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] when the member does not exist.
    pub async fn set_member_status(
        &mut self,
        _member: &MemberId,
        _status: &MemberStatus,
    ) -> StoreResult<()> {
        Err(StoreError::NotImplemented)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{DATABASE_FILE, Store};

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
}
