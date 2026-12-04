//! `SupervisorStore`: the writes to `sessions`, `turns` and `turn_events`
//! (`docs/design.md`, section 3.3).
//!
//! Stub of wave 0 (#56). Issue #57 writes the bodies.

use sqlx::SqlitePool;

use super::{StoreError, StoreResult};
use crate::model::{
    MemberId, Route, SessionId, SessionOrigin, SessionRowId, StopReason, TurnEventKind, TurnId,
    TurnState, TurnTrigger, UnixMillis,
};

/// The writer of the supervisor tables. Clones share the pools.
#[derive(Debug, Clone)]
pub struct SupervisorStore {
    #[allow(dead_code, reason = "Issue #57 writes the bodies.")]
    writer: SqlitePool,
    #[allow(dead_code, reason = "Issue #57 writes the bodies.")]
    reader: SqlitePool,
}

/// A row of `sessions`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRow {
    pub id: SessionRowId,
    pub member: MemberId,
    /// The session ID of the vendor.
    pub vendor: SessionId,
    pub origin: SessionOrigin,
    pub route: Option<Route>,
    pub started_at: UnixMillis,
    pub ended_at: Option<UnixMillis>,
}

/// A turn to write at `TurnStarted`. Its state is `running`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewTurn {
    pub id: TurnId,
    pub member: MemberId,
    pub session: SessionRowId,
    /// M1 writes `Start` and `Delivery`.
    pub trigger: TurnTrigger,
    /// The text of the turn input.
    pub input: String,
}

/// The usage of a turn, from the last `Usage` event.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TurnUsage {
    pub context_tokens: u64,
    pub context_window: Option<u64>,
    pub input_tokens: u64,
    pub output_tokens: u64,
}

/// A row of `turns`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnRow {
    pub id: TurnId,
    pub member: MemberId,
    pub session: SessionRowId,
    pub trigger: TurnTrigger,
    pub state: TurnState,
    pub input: String,
    /// `None` when `end_turn` got no usage.
    pub usage: Option<TurnUsage>,
    pub started_at: UnixMillis,
    pub ended_at: Option<UnixMillis>,
}

/// A row of `turn_events`: one item of the transcript of a turn.
#[derive(Debug, Clone, PartialEq)]
pub struct TurnEventRow {
    pub turn: TurnId,
    pub idx: u32,
    pub kind: TurnEventKind,
    pub payload: serde_json::Value,
}

impl SupervisorStore {
    pub(super) fn new(writer: SqlitePool, reader: SqlitePool) -> Self {
        Self { writer, reader }
    }

    /// Writes a session row. The supervisor writes it at the first
    /// `TurnStarted` of a new session (PRD 6.1).
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn open_session(
        &self,
        _member: &MemberId,
        _vendor: &SessionId,
        _origin: SessionOrigin,
        _route: Route,
    ) -> StoreResult<SessionRowId> {
        Err(StoreError::NotImplemented)
    }

    /// The session row of the member with no `ended_at`.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn open_session_of(&self, _member: &MemberId) -> StoreResult<Option<SessionRow>> {
        Err(StoreError::NotImplemented)
    }

    /// Writes `ended_at` of a session row.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn end_session(&self, _id: &SessionRowId) -> StoreResult<()> {
        Err(StoreError::NotImplemented)
    }

    /// Writes a turn in the state `running`.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn begin_turn(&self, _turn: &NewTurn) -> StoreResult<()> {
        Err(StoreError::NotImplemented)
    }

    /// Writes the end state, the usage and `ended_at` of a turn.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn end_turn(
        &self,
        _turn: &TurnId,
        _stop: StopReason,
        _usage: Option<&TurnUsage>,
    ) -> StoreResult<()> {
        Err(StoreError::NotImplemented)
    }

    /// Writes one transcript row.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn append_turn_event(
        &self,
        _turn: &TurnId,
        _idx: u32,
        _kind: TurnEventKind,
        _payload: &serde_json::Value,
    ) -> StoreResult<()> {
        Err(StoreError::NotImplemented)
    }

    /// The turns of the member, in the order in which they started.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn turns_of(&self, _member: &MemberId) -> StoreResult<Vec<TurnRow>> {
        Err(StoreError::NotImplemented)
    }

    /// The transcript of a turn, in `idx` order.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn turn_events(&self, _turn: &TurnId) -> StoreResult<Vec<TurnEventRow>> {
        Err(StoreError::NotImplemented)
    }

    /// Startup. Each turn in `running` goes to `interrupted`. Returns the
    /// count.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn close_open_turns(&self) -> StoreResult<u32> {
        Err(StoreError::NotImplemented)
    }
}
