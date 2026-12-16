//! `SupervisorStore`: the writes to `sessions`, `turns` and `turn_events`
//! (`docs/design.md`, section 3.3), and the start facts of M3
//! (`docs/design-m3.md`, sections 4.2 and 6.5). `approvals.rs` holds the
//! writes to `approvals`.
//!
//! Each write is one transaction on the write pool. Each read is one read on
//! the read pool.

use std::fmt;

use sqlx::SqlitePool;
use sqlx::sqlite::SqliteRow;

use super::rows;
use super::{StoreClock, StoreError, StoreResult};
use crate::model::{
    MemberId, Route, SessionId, SessionOrigin, SessionRowId, StopReason, TurnEventKind, TurnId,
    TurnState, TurnTrigger, UnixMillis,
};

/// The writer of the supervisor tables. Clones share the pools.
#[derive(Debug, Clone)]
pub struct SupervisorStore {
    pub(super) writer: SqlitePool,
    pub(super) reader: SqlitePool,
    /// Stamps `started_at` and `ended_at`.
    pub(super) clock: StoreClock,
}

/// What the member actor needs at its start to choose the first step
/// (`docs/design-m3.md`, sections 4.2 and 6.5). `Debug` prints no note.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct StartFacts {
    /// The open session row: its vendor ID, its origin, and whether its
    /// first turn completed.
    pub open_session: Option<OpenSessionFacts>,
    /// `members.adopt_session` when the member has no session row at all.
    pub adopt: Option<SessionId>,
    /// The note of the newest ended session row of the member, when no later
    /// row exists, or when the only later row is the open row with the
    /// origin `restarted` that is not ready: a handoff that no new session
    /// has completed (section 8.6).
    pub handoff_note: Option<String>,
}

impl fmt::Debug for StartFacts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StartFacts")
            .field("open_session", &self.open_session)
            .field("adopt", &self.adopt.is_some())
            .field(
                "handoff_note",
                &self.handoff_note.as_ref().map(|note| note.len()),
            )
            .finish()
    }
}

/// The open session row of [`StartFacts`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenSessionFacts {
    pub vendor: SessionId,
    pub origin: SessionOrigin,
    /// `ready_at` is set: the first turn of the session completed.
    pub ready: bool,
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
    /// M5: the `replace_count` of the member row that the actor read for the
    /// launch settings of this session (`docs/design-m5.md`, sections 8.2
    /// and 10.2). A row with a lower value than the member row was replaced.
    pub replace_count: u32,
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

fn session_from_row(row: &SqliteRow) -> StoreResult<SessionRow> {
    Ok(SessionRow {
        id: SessionRowId(rows::get_text(row, "id")?),
        member: MemberId(rows::get_text(row, "member_id")?),
        vendor: SessionId(rows::get_text(row, "vendor_session_id")?),
        origin: rows::get_enum(row, "origin")?,
        route: rows::get_opt_enum(row, "route")?,
        started_at: rows::get_i64(row, "started_at")?,
        ended_at: rows::get_opt_i64(row, "ended_at")?,
        replace_count: rows::get_u32(row, "replace_count")?,
    })
}

pub(super) fn turn_from_row(row: &SqliteRow) -> StoreResult<TurnRow> {
    let context_tokens = rows::get_opt_u64(row, "context_tokens")?;
    let input_tokens = rows::get_opt_u64(row, "input_tokens")?;
    let output_tokens = rows::get_opt_u64(row, "output_tokens")?;
    let context_window = rows::get_opt_u64(row, "context_window")?;
    // `end_turn` writes the three counts together, or none of them.
    let usage = match (context_tokens, input_tokens, output_tokens) {
        (Some(context_tokens), Some(input_tokens), Some(output_tokens)) => Some(TurnUsage {
            context_tokens,
            context_window,
            input_tokens,
            output_tokens,
        }),
        _ => None,
    };
    Ok(TurnRow {
        id: TurnId(rows::get_text(row, "id")?),
        member: MemberId(rows::get_text(row, "member_id")?),
        session: SessionRowId(rows::get_text(row, "session_id")?),
        trigger: rows::get_enum(row, "trigger")?,
        state: rows::get_enum(row, "state")?,
        input: rows::get_text(row, "input")?,
        usage,
        started_at: rows::get_i64(row, "started_at")?,
        ended_at: rows::get_opt_i64(row, "ended_at")?,
    })
}

pub(super) fn turn_event_from_row(row: &SqliteRow) -> StoreResult<TurnEventRow> {
    Ok(TurnEventRow {
        turn: TurnId(rows::get_text(row, "turn_id")?),
        idx: rows::get_u32(row, "idx")?,
        kind: rows::get_enum(row, "type")?,
        payload: rows::parse_json(&rows::get_text(row, "payload_json")?, "payload_json")?,
    })
}

impl SupervisorStore {
    pub(super) fn new(writer: SqlitePool, reader: SqlitePool, clock: StoreClock) -> Self {
        Self {
            writer,
            reader,
            clock,
        }
    }

    /// Writes a session row. The supervisor writes it at the first
    /// `TurnStarted` of a new session (PRD 6.1). M5: `replace_count` is the
    /// `replace_count` of the member row that the actor read for the launch
    /// settings of the session, never a new read (`docs/design-m5.md`,
    /// section 8.2).
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Conflict`] when the member has an open session,
    /// and [`StoreError::NotFound`] when the member does not exist.
    pub async fn open_session(
        &self,
        member: &MemberId,
        vendor: &SessionId,
        origin: SessionOrigin,
        route: Route,
        replace_count: u32,
    ) -> StoreResult<SessionRowId> {
        let id = SessionRowId::new_v7();
        sqlx::query(
            "INSERT INTO sessions (id, member_id, vendor_session_id, origin, route, started_at, \
               replace_count) \
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(id.as_str())
        .bind(member.as_str())
        .bind(vendor.as_str())
        .bind(origin.as_str())
        .bind(route.as_str())
        .bind(self.clock.now())
        .bind(replace_count)
        .execute(&self.writer)
        .await
        .map_err(|error| {
            rows::write_error(
                error,
                || format!("member {member} has an open session"),
                || format!("member {member} does not exist"),
            )
        })?;
        Ok(id)
    }

    /// The session row of the member with no `ended_at`.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn open_session_of(&self, member: &MemberId) -> StoreResult<Option<SessionRow>> {
        let row = sqlx::query(
            "SELECT id, member_id, vendor_session_id, origin, route, started_at, ended_at, \
               replace_count \
             FROM sessions WHERE member_id = ? AND ended_at IS NULL",
        )
        .bind(member.as_str())
        .fetch_optional(&self.reader)
        .await?;
        row.as_ref().map(session_from_row).transpose()
    }

    /// Writes `ended_at` of a session row. A session that already ended keeps
    /// its first `ended_at`.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] when the row does not exist.
    pub async fn end_session(&self, id: &SessionRowId) -> StoreResult<()> {
        let result =
            sqlx::query("UPDATE sessions SET ended_at = COALESCE(ended_at, ?) WHERE id = ?")
                .bind(self.clock.now())
                .bind(id.as_str())
                .execute(&self.writer)
                .await?;
        if result.rows_affected() == 0 {
            return Err(StoreError::NotFound(format!("session {}", id.as_str())));
        }
        Ok(())
    }

    /// `Effect::EndSession` (`docs/design-m3.md`, sections 4.2 and 6.5):
    /// ends the open session row of `member` whose vendor session is
    /// `vendor`, in one statement. A late or repeated end thus never ends a
    /// newer row (issue #306). With `keep_note` the row takes the note of the
    /// newest ended row of the member as it ends, so that `start_facts` still
    /// gives that note: the row of a handoff session that the CLI lost before
    /// its first turn completed (section 6.5). Without `keep_note` the row
    /// ends with no note (Start fresh, a removed member, a lost session that
    /// owes no handoff).
    ///
    /// Returns `true` when a row ended. No open row of `vendor` (the row
    /// ended before, it never opened, or another row is open) is `false`,
    /// with no write.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`] when the write fails.
    pub async fn end_open_session(
        &self,
        member: &MemberId,
        vendor: &SessionId,
        keep_note: bool,
    ) -> StoreResult<bool> {
        // The subquery reads the rows before the update, so the row that
        // ends here is not the newest ended row of the subquery. Its order
        // is the order of `start_facts`. `COALESCE`: the statement never
        // writes over a note that the row has (an open row has none today).
        let result = sqlx::query(
            "UPDATE sessions SET ended_at = ?, handoff_note = CASE WHEN ? THEN \
             COALESCE(handoff_note, \
              (SELECT older.handoff_note FROM sessions AS older \
               WHERE older.member_id = sessions.member_id AND older.ended_at IS NOT NULL \
               ORDER BY older.ended_at DESC, older.started_at DESC, older.rowid DESC LIMIT 1)) \
             ELSE handoff_note END \
             WHERE member_id = ? AND vendor_session_id = ? AND ended_at IS NULL",
        )
        .bind(self.clock.now())
        .bind(keep_note)
        .bind(member.as_str())
        .bind(vendor.as_str())
        .execute(&self.writer)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// PRD 8.5 step 2 (`docs/design-m3.md`, section 8.6): writes the handoff
    /// note into the session row `id` and ends that row, in one statement.
    /// The note is thus in the store exactly when the old session has
    /// ended. A row that ended with a note keeps its first `ended_at`; the
    /// note is written again, so a repeat is harmless. A row that ended with
    /// no note gets none: a note is only in a row that ended in a handoff,
    /// or in the row of its new session that ended before it was ready
    /// ([`Self::end_open_session`]).
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] when the row does not exist, or when
    /// it ended with no note.
    pub async fn end_session_with_note(&self, id: &SessionRowId, note: &str) -> StoreResult<()> {
        let result = sqlx::query(
            "UPDATE sessions SET handoff_note = ?, ended_at = COALESCE(ended_at, ?) \
             WHERE id = ? AND (ended_at IS NULL OR handoff_note IS NOT NULL)",
        )
        .bind(note)
        .bind(self.clock.now())
        .bind(id.as_str())
        .execute(&self.writer)
        .await?;
        if result.rows_affected() == 0 {
            return Err(StoreError::NotFound(format!("session {}", id.as_str())));
        }
        Ok(())
    }

    /// The first turn of the vendor session `vendor` completed: writes
    /// `ready_at` of its open row (section 6.5). A row that is ready keeps
    /// its first time. The write names its row, so it never marks an older
    /// row that is still open (issue #306).
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] when the member has no open row of
    /// `vendor`.
    pub async fn mark_session_ready(
        &self,
        member: &MemberId,
        vendor: &SessionId,
    ) -> StoreResult<()> {
        let result = sqlx::query(
            "UPDATE sessions SET ready_at = COALESCE(ready_at, ?) \
             WHERE member_id = ? AND vendor_session_id = ? AND ended_at IS NULL",
        )
        .bind(self.clock.now())
        .bind(member.as_str())
        .bind(vendor.as_str())
        .execute(&self.writer)
        .await?;
        if result.rows_affected() == 0 {
            return Err(StoreError::NotFound(format!(
                "member {member} has no open row of that session"
            )));
        }
        Ok(())
    }

    /// What the actor needs at its start to choose the first step (section
    /// 6.5). One read transaction.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] when the member does not exist.
    pub async fn start_facts(&self, member: &MemberId) -> StoreResult<StartFacts> {
        let mut tx = self.reader.begin().await?;
        let adopt: Option<Option<String>> =
            sqlx::query_scalar("SELECT adopt_session FROM members WHERE id = ?")
                .bind(member.as_str())
                .fetch_optional(&mut *tx)
                .await?;
        let Some(adopt) = adopt else {
            return Err(StoreError::NotFound(format!("member {member}")));
        };
        let open = sqlx::query(
            "SELECT vendor_session_id, origin, ready_at FROM sessions \
             WHERE member_id = ? AND ended_at IS NULL",
        )
        .bind(member.as_str())
        .fetch_optional(&mut *tx)
        .await?;
        let open_session = open
            .as_ref()
            .map(|row| -> StoreResult<OpenSessionFacts> {
                Ok(OpenSessionFacts {
                    vendor: SessionId(rows::get_text(row, "vendor_session_id")?),
                    origin: rows::get_enum(row, "origin")?,
                    ready: rows::get_opt_i64(row, "ready_at")?.is_some(),
                })
            })
            .transpose()?;
        // The newest ended row. Only the open row can be later than it. Only
        // `end_session_with_note` and `end_open_session` with `keep_note`
        // write a note, and only into a row as it ends, so an open row never
        // has a note.
        let last_ended: Option<Option<String>> = sqlx::query_scalar(
            "SELECT handoff_note FROM sessions \
             WHERE member_id = ? AND ended_at IS NOT NULL \
             ORDER BY ended_at DESC, started_at DESC, rowid DESC LIMIT 1",
        )
        .bind(member.as_str())
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        let has_ended_row = last_ended.is_some();
        let handoff_pending = match &open_session {
            None => true,
            Some(open) => open.origin == SessionOrigin::Restarted && !open.ready,
        };
        let handoff_note = if handoff_pending {
            last_ended.flatten()
        } else {
            None
        };
        // `adopt` counts only for a member with no session row at all.
        let adopt = if open_session.is_none() && !has_ended_row {
            adopt.map(SessionId)
        } else {
            None
        };
        Ok(StartFacts {
            open_session,
            adopt,
            handoff_note,
        })
    }

    /// Writes a turn in the state `running`.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Conflict`] when a turn has the same ID, and
    /// [`StoreError::NotFound`] when the member or the session does not
    /// exist.
    pub async fn begin_turn(&self, turn: &NewTurn) -> StoreResult<()> {
        sqlx::query(
            "INSERT INTO turns (id, member_id, session_id, trigger, state, input, started_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(turn.id.as_str())
        .bind(turn.member.as_str())
        .bind(turn.session.as_str())
        .bind(turn.trigger.as_str())
        .bind(TurnState::Running.as_str())
        .bind(&turn.input)
        .bind(self.clock.now())
        .execute(&self.writer)
        .await
        .map_err(|error| {
            rows::write_error(
                error,
                || format!("turn {} exists", turn.id),
                || format!("turn {}: the member or the session does not exist", turn.id),
            )
        })?;
        Ok(())
    }

    /// Writes the end state, the usage and `ended_at` of a turn. With no
    /// usage, the usage columns stay empty. A turn that already ended keeps
    /// its first end: its state, usage and `ended_at` do not change, and the
    /// call returns `Ok`. `end_session` and `ProcessLog::record_ended` follow
    /// the same rule.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] when the turn does not exist.
    pub async fn end_turn(
        &self,
        turn: &TurnId,
        stop: StopReason,
        usage: Option<&TurnUsage>,
    ) -> StoreResult<()> {
        let mut tx = rows::begin_write(&self.writer).await?;
        let result = sqlx::query(
            "UPDATE turns SET state = ?, context_tokens = ?, context_window = ?, \
               input_tokens = ?, output_tokens = ?, ended_at = ? \
             WHERE id = ? AND ended_at IS NULL",
        )
        .bind(TurnState::from(stop).as_str())
        .bind(usage.map(|usage| rows::tokens_to_sql(usage.context_tokens)))
        .bind(usage.and_then(|usage| usage.context_window.map(rows::tokens_to_sql)))
        .bind(usage.map(|usage| rows::tokens_to_sql(usage.input_tokens)))
        .bind(usage.map(|usage| rows::tokens_to_sql(usage.output_tokens)))
        .bind(self.clock.now())
        .bind(turn.as_str())
        .execute(&mut *tx)
        .await?;
        if result.rows_affected() == 0 {
            let exists: Option<i64> = sqlx::query_scalar("SELECT 1 FROM turns WHERE id = ?")
                .bind(turn.as_str())
                .fetch_optional(&mut *tx)
                .await?;
            if exists.is_none() {
                return Err(StoreError::NotFound(format!("turn {turn}")));
            }
        }
        tx.commit().await?;
        Ok(())
    }

    /// Sets the trigger of a turn to `cli` and clears its input text: the
    /// turn began as the turn of a prompt, but the CLI started it by itself
    /// (issue #195). A turn that does not exist is not an error.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`] when the write fails.
    pub async fn mark_cli_turn(&self, turn: &TurnId) -> StoreResult<()> {
        sqlx::query("UPDATE turns SET trigger = ?, input = '' WHERE id = ?")
            .bind(TurnTrigger::Cli.as_str())
            .bind(turn.as_str())
            .execute(&self.writer)
            .await?;
        Ok(())
    }

    /// Writes one transcript row.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Conflict`] when the turn has a row with this
    /// `idx`, and [`StoreError::NotFound`] when the turn does not exist.
    pub async fn append_turn_event(
        &self,
        turn: &TurnId,
        idx: u32,
        kind: TurnEventKind,
        payload: &serde_json::Value,
    ) -> StoreResult<()> {
        sqlx::query(
            "INSERT INTO turn_events (turn_id, idx, type, payload_json) VALUES (?, ?, ?, ?)",
        )
        .bind(turn.as_str())
        .bind(i64::from(idx))
        .bind(kind.as_str())
        .bind(payload.to_string())
        .execute(&self.writer)
        .await
        .map_err(|error| {
            rows::write_error(
                error,
                || format!("turn {turn}, event {idx} exists"),
                || format!("turn {turn} does not exist"),
            )
        })?;
        Ok(())
    }

    /// The turns of the member, in the order in which they started.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn turns_of(&self, member: &MemberId) -> StoreResult<Vec<TurnRow>> {
        let rows = sqlx::query(
            "SELECT id, member_id, session_id, trigger, state, input, context_tokens, \
               context_window, input_tokens, output_tokens, started_at, ended_at \
             FROM turns WHERE member_id = ? ORDER BY started_at, rowid",
        )
        .bind(member.as_str())
        .fetch_all(&self.reader)
        .await?;
        rows.iter().map(turn_from_row).collect()
    }

    /// The transcript of a turn, in `idx` order.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn turn_events(&self, turn: &TurnId) -> StoreResult<Vec<TurnEventRow>> {
        let rows = sqlx::query(
            "SELECT turn_id, idx, type, payload_json FROM turn_events \
             WHERE turn_id = ? ORDER BY idx",
        )
        .bind(turn.as_str())
        .fetch_all(&self.reader)
        .await?;
        rows.iter().map(turn_event_from_row).collect()
    }

    /// Startup. Each turn in `running` goes to `interrupted`, with `ended_at`.
    /// Returns the count.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn close_open_turns(&self) -> StoreResult<u32> {
        let result = sqlx::query("UPDATE turns SET state = ?, ended_at = ? WHERE state = ?")
            .bind(TurnState::Interrupted.as_str())
            .bind(self.clock.now())
            .bind(TurnState::Running.as_str())
            .execute(&self.writer)
            .await?;
        Ok(rows::count(result.rows_affected()))
    }
}

/// The M4 write of #311 (`docs/design-m4.md`, sections 4.2 and 13.1).
impl SupervisorStore {
    /// `Effect::DropHandoffNote` (#311): clears the handoff note that waits
    /// for the next start of the member, in one statement. That is the note
    /// of its newest ended session row, when no row is open or the open row
    /// is a `restarted` row that is not ready: the rule of
    /// [`Self::start_facts`]. A Start fresh with no open row ends no row, so
    /// it clears the note here; a stop of the core before the first turn of
    /// the new session completes then gives no `Handoff` start with the old
    /// note. The note is cleared, not moved: no UI shows old notes.
    ///
    /// Returns `true` when it cleared a note. No waiting note is `false`,
    /// with no write, so a repeat is harmless.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`] when the write fails.
    pub async fn drop_handoff_note(&mut self, member: &MemberId) -> StoreResult<bool> {
        // The order of the newest ended row is the order of `start_facts`.
        let result = sqlx::query(
            "UPDATE sessions SET handoff_note = NULL \
             WHERE rowid = \
               (SELECT newest.rowid FROM sessions AS newest \
                WHERE newest.member_id = ? AND newest.ended_at IS NOT NULL \
                ORDER BY newest.ended_at DESC, newest.started_at DESC, newest.rowid DESC \
                LIMIT 1) \
             AND handoff_note IS NOT NULL \
             AND NOT EXISTS \
               (SELECT 1 FROM sessions AS open \
                WHERE open.member_id = ? AND open.ended_at IS NULL \
                AND NOT (open.origin = ? AND open.ready_at IS NULL))",
        )
        .bind(member.as_str())
        .bind(member.as_str())
        .bind(SessionOrigin::Restarted.as_str())
        .execute(&self.writer)
        .await?;
        Ok(result.rows_affected() > 0)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::hub::testing::{agent, human, open, room};
    use super::super::{Store, StoreError};
    use super::*;
    use crate::model::Member;

    /// A store with one room and two agents.
    async fn setup() -> (tempfile::TempDir, Store, SupervisorStore, Member, Member) {
        let (dir, store, mut writer) = open().await;
        let room = room("alpha");
        let (a, b) = (agent(&room, "impl"), agent(&room, "review"));
        writer
            .create_room(&room, &[human(&room), a.clone(), b.clone()])
            .await
            .unwrap();
        let supervisor = store.supervisor();
        (dir, store, supervisor, a, b)
    }

    /// M5 (`docs/design-m5.md`, sections 8.2 and 10.2): the open of a
    /// session writes the `replace_count` that the actor gives, and the
    /// open row reads it back.
    #[tokio::test]
    async fn the_open_of_a_session_writes_its_replace_count() {
        let (_dir, _store, supervisor, a, b) = setup().await;
        let id = supervisor
            .open_session(
                &a.id,
                &SessionId::from("vendor-a"),
                SessionOrigin::Started,
                Route::Subscription,
                3,
            )
            .await
            .unwrap();
        let open = supervisor.open_session_of(&a.id).await.unwrap().unwrap();
        assert_eq!((open.id, open.replace_count), (id, 3));
        supervisor
            .open_session(
                &b.id,
                &SessionId::from("vendor-b"),
                SessionOrigin::Restarted,
                Route::Subscription,
                0,
            )
            .await
            .unwrap();
        let open = supervisor.open_session_of(&b.id).await.unwrap().unwrap();
        assert_eq!(open.replace_count, 0);
    }

    #[tokio::test]
    async fn a_session_opens_one_time_and_ends() {
        let (_dir, _store, supervisor, a, b) = setup().await;
        assert_eq!(supervisor.open_session_of(&a.id).await.unwrap(), None);

        let vendor = SessionId::from("vendor-1");
        let id = supervisor
            .open_session(
                &a.id,
                &vendor,
                SessionOrigin::Started,
                Route::Subscription,
                0,
            )
            .await
            .unwrap();
        let open = supervisor.open_session_of(&a.id).await.unwrap().unwrap();
        assert_eq!(
            SessionRow {
                started_at: 0,
                ..open.clone()
            },
            SessionRow {
                id: id.clone(),
                member: a.id.clone(),
                vendor: vendor.clone(),
                origin: SessionOrigin::Started,
                route: Some(Route::Subscription),
                started_at: 0,
                ended_at: None,
                replace_count: 0,
            }
        );
        assert!(open.started_at > 0);
        // The other member has no session.
        assert_eq!(supervisor.open_session_of(&b.id).await.unwrap(), None);

        // A second open session of one member is a conflict.
        let error = supervisor
            .open_session(
                &a.id,
                &vendor,
                SessionOrigin::Started,
                Route::Subscription,
                0,
            )
            .await
            .unwrap_err();
        assert!(matches!(error, StoreError::Conflict(_)), "{error:?}");
        let error = supervisor
            .open_session(
                &MemberId::from("nobody"),
                &vendor,
                SessionOrigin::Started,
                Route::ApiKey,
                0,
            )
            .await
            .unwrap_err();
        assert!(matches!(error, StoreError::NotFound(_)), "{error:?}");

        supervisor.end_session(&id).await.unwrap();
        assert_eq!(supervisor.open_session_of(&a.id).await.unwrap(), None);
        // An end again is accepted.
        supervisor.end_session(&id).await.unwrap();

        // Then a new session can open.
        let next = supervisor
            .open_session(
                &a.id,
                &SessionId::from("vendor-2"),
                SessionOrigin::Restarted,
                Route::ApiKey,
                0,
            )
            .await
            .unwrap();
        assert_ne!(next, id);
        let open = supervisor.open_session_of(&a.id).await.unwrap().unwrap();
        assert_eq!(
            (open.id, open.origin, open.route),
            (next, SessionOrigin::Restarted, Some(Route::ApiKey))
        );

        let error = supervisor
            .end_session(&SessionRowId::from("none"))
            .await
            .unwrap_err();
        assert!(matches!(error, StoreError::NotFound(_)), "{error:?}");
    }

    /// `docs/design-m3.md`, section 6.5: the facts of each start.
    #[tokio::test]
    async fn start_facts_give_the_open_row_the_adopt_id_and_the_handoff_note() {
        let (_dir, store, mut writer) = open().await;
        let room = room("alpha");
        let a = agent(&room, "impl");
        // A member to adopt a session.
        let b = Member {
            adopt_session: Some(SessionId::from("v-adopt")),
            ..agent(&room, "review")
        };
        writer
            .create_room(&room, &[human(&room), a.clone(), b.clone()])
            .await
            .unwrap();
        let supervisor = store.supervisor();
        // A new member: no facts.
        assert_eq!(
            format!("{:?}", supervisor.start_facts(&a.id).await.unwrap()),
            format!("{:?}", StartFacts::default())
        );
        let error = supervisor
            .start_facts(&MemberId::from("nobody"))
            .await
            .unwrap_err();
        assert!(matches!(error, StoreError::NotFound(_)), "{error:?}");

        // The member to adopt a session, with no row: `adopt`.
        let facts = supervisor.start_facts(&b.id).await.unwrap();
        assert_eq!(facts.adopt, Some(SessionId::from("v-adopt")));
        assert!(facts.open_session.is_none());
        // Its open `adopted` row: no `adopt` and not ready, then ready.
        supervisor
            .open_session(
                &b.id,
                &SessionId::from("v-adopt"),
                SessionOrigin::Adopted,
                Route::Subscription,
                0,
            )
            .await
            .unwrap();
        let facts = supervisor.start_facts(&b.id).await.unwrap();
        assert_eq!(facts.adopt, None);
        let open = facts.open_session.unwrap();
        assert_eq!(
            (open.vendor, open.origin, open.ready),
            (SessionId::from("v-adopt"), SessionOrigin::Adopted, false)
        );
        let adopted = SessionId::from("v-adopt");
        // Another vendor session: `NotFound`, no write.
        let error = supervisor
            .mark_session_ready(&b.id, &SessionId::from("v-other"))
            .await
            .unwrap_err();
        assert!(matches!(error, StoreError::NotFound(_)), "{error:?}");
        assert!(
            !supervisor
                .start_facts(&b.id)
                .await
                .unwrap()
                .open_session
                .unwrap()
                .ready
        );
        supervisor
            .mark_session_ready(&b.id, &adopted)
            .await
            .unwrap();
        supervisor
            .mark_session_ready(&b.id, &adopted)
            .await
            .unwrap();
        assert!(
            supervisor
                .start_facts(&b.id)
                .await
                .unwrap()
                .open_session
                .unwrap()
                .ready
        );

        // A restart with handoff: one write puts the note into the row and
        // ends it, and the next start gets the note.
        let error = supervisor
            .end_session_with_note(&SessionRowId::from("none"), "the note")
            .await
            .unwrap_err();
        assert!(matches!(error, StoreError::NotFound(_)), "{error:?}");
        let error = supervisor
            .mark_session_ready(&a.id, &SessionId::from("v1"))
            .await
            .unwrap_err();
        assert!(matches!(error, StoreError::NotFound(_)), "{error:?}");
        let first = supervisor
            .open_session(
                &a.id,
                &SessionId::from("v1"),
                SessionOrigin::Started,
                Route::Subscription,
                0,
            )
            .await
            .unwrap();
        supervisor
            .end_session_with_note(&first, "the note")
            .await
            .unwrap();
        let ended = session_ended_at(&supervisor, &first).await;
        assert!(ended.is_some());
        // A repeat is harmless: the row keeps its first end.
        supervisor
            .end_session_with_note(&first, "the note")
            .await
            .unwrap();
        assert_eq!(session_ended_at(&supervisor, &first).await, ended);
        let facts = supervisor.start_facts(&a.id).await.unwrap();
        assert!(facts.open_session.is_none());
        assert_eq!(facts.handoff_note.as_deref(), Some("the note"));
        // The new `restarted` row that is not ready keeps the note.
        supervisor
            .open_session(
                &a.id,
                &SessionId::from("v2"),
                SessionOrigin::Restarted,
                Route::Subscription,
                0,
            )
            .await
            .unwrap();
        let facts = supervisor.start_facts(&a.id).await.unwrap();
        assert_eq!(facts.handoff_note.as_deref(), Some("the note"));
        // A ready row needs no note.
        supervisor
            .mark_session_ready(&a.id, &SessionId::from("v2"))
            .await
            .unwrap();
        let facts = supervisor.start_facts(&a.id).await.unwrap();
        assert_eq!(facts.handoff_note, None);
        // The debug text holds no note.
        assert!(!format!("{facts:?}").contains("the note"));
        // A later Start fresh ends that row with no note. A crash before the
        // next row opens gets no old note (review of PR #289, P1-1).
        let second = supervisor.open_session_of(&a.id).await.unwrap().unwrap();
        supervisor.end_session(&second.id).await.unwrap();
        let facts = supervisor.start_facts(&a.id).await.unwrap();
        assert!(facts.open_session.is_none());
        assert_eq!(facts.handoff_note, None);
    }

    /// Review of PR #289, P1-1: the note goes only into the row of its ID,
    /// never into a newer row of the member.
    #[tokio::test]
    async fn the_note_goes_only_into_the_row_of_its_id() {
        let (_dir, _store, supervisor, a, _b) = setup().await;
        let old = supervisor
            .open_session(
                &a.id,
                &SessionId::from("v1"),
                SessionOrigin::Started,
                Route::Subscription,
                0,
            )
            .await
            .unwrap();
        supervisor
            .end_session_with_note(&old, "note")
            .await
            .unwrap();
        let new = supervisor
            .open_session(
                &a.id,
                &SessionId::from("v2"),
                SessionOrigin::Restarted,
                Route::Subscription,
                0,
            )
            .await
            .unwrap();
        // A late repeat of the write for the old row.
        supervisor
            .end_session_with_note(&old, "note")
            .await
            .unwrap();
        let open = supervisor.open_session_of(&a.id).await.unwrap().unwrap();
        assert_eq!(open.id, new);
        // A row that ended with no note gets none (round 2, P3-A).
        supervisor.end_session(&new).await.unwrap();
        let error = supervisor
            .end_session_with_note(&new, "late note")
            .await
            .unwrap_err();
        assert!(matches!(error, StoreError::NotFound(_)), "{error:?}");
        let note: Option<String> =
            sqlx::query_scalar("SELECT handoff_note FROM sessions WHERE id = ?")
                .bind(new.as_str())
                .fetch_one(&supervisor.reader)
                .await
                .unwrap();
        assert_eq!(note, None);
    }

    async fn note_of(
        supervisor: &SupervisorStore,
        member: &MemberId,
        vendor: &str,
    ) -> Option<String> {
        sqlx::query_scalar(
            "SELECT handoff_note FROM sessions WHERE member_id = ? AND vendor_session_id = ?",
        )
        .bind(member.as_str())
        .bind(vendor)
        .fetch_one(&supervisor.reader)
        .await
        .unwrap()
    }

    /// Issue #306: `end_open_session` ends only the open row of its vendor
    /// session, keeps the handoff note when it is asked to, and does nothing
    /// for a row that is not open.
    #[tokio::test]
    async fn end_open_session_ends_only_its_open_row_and_can_keep_the_note() {
        let (_dir, _store, supervisor, a, b) = setup().await;
        let open = |member: &MemberId, vendor: &str, origin: SessionOrigin| {
            let (supervisor, member, vendor) =
                (supervisor.clone(), member.clone(), SessionId::from(vendor));
            async move {
                supervisor
                    .open_session(&member, &vendor, origin, Route::Subscription, 0)
                    .await
                    .unwrap()
            }
        };
        let end = |member: &MemberId, vendor: &str, keep_note: bool| {
            let (supervisor, member, vendor) =
                (supervisor.clone(), member.clone(), SessionId::from(vendor));
            async move {
                supervisor
                    .end_open_session(&member, &vendor, keep_note)
                    .await
                    .unwrap()
            }
        };
        // A handoff: the old row ends with the note, the new `restarted` row
        // opens and is not ready.
        let old = open(&a.id, "v1", SessionOrigin::Started).await;
        supervisor
            .end_session_with_note(&old, "the note")
            .await
            .unwrap();
        let new = open(&a.id, "v2", SessionOrigin::Restarted).await;
        // Another vendor session, or the same vendor ID of another member:
        // no write.
        assert!(!end(&a.id, "v-other", true).await);
        assert!(!end(&b.id, "v2", true).await);
        assert!(
            !end(&a.id, "v1", false).await,
            "an ended row stays as it is"
        );
        assert_eq!(
            note_of(&supervisor, &a.id, "v1").await.as_deref(),
            Some("the note")
        );
        assert_eq!(
            supervisor.open_session_of(&a.id).await.unwrap().unwrap().id,
            new
        );

        // The CLI lost the new session before its first turn completed: the
        // row ends and keeps the note, so the next start gets it (6.5).
        assert!(end(&a.id, "v2", true).await);
        let ended = session_ended_at(&supervisor, &new).await;
        assert!(ended.is_some());
        let facts = supervisor.start_facts(&a.id).await.unwrap();
        assert!(facts.open_session.is_none());
        assert_eq!(facts.handoff_note.as_deref(), Some("the note"));
        // A late or repeated end is no write: the row keeps its first end.
        assert!(!end(&a.id, "v2", true).await);
        assert!(!end(&a.id, "v2", false).await);
        assert_eq!(session_ended_at(&supervisor, &new).await, ended);
        assert_eq!(
            note_of(&supervisor, &a.id, "v2").await.as_deref(),
            Some("the note")
        );

        // The same again: the note goes from row to row.
        open(&a.id, "v3", SessionOrigin::Restarted).await;
        assert!(end(&a.id, "v3", true).await);
        let facts = supervisor.start_facts(&a.id).await.unwrap();
        assert_eq!(facts.handoff_note.as_deref(), Some("the note"));
        // A new row that opens is not ready and keeps the note.
        open(&a.id, "v4", SessionOrigin::Restarted).await;
        let facts = supervisor.start_facts(&a.id).await.unwrap();
        assert_eq!(facts.handoff_note.as_deref(), Some("the note"));

        // Start fresh ends that row with no note (section 9.4). A crash
        // before the next row opens gets no old note: the next start is
        // `Plain`.
        assert!(end(&a.id, "v4", false).await);
        let facts = supervisor.start_facts(&a.id).await.unwrap();
        assert!(facts.open_session.is_none());
        assert_eq!(facts.handoff_note, None);
        // A crash after the row of the Start fresh opened, before its first
        // turn completed: a `restarted` row that is not ready, with no note.
        // The next start runs the Start fresh first turn again (6.5).
        open(&a.id, "v5", SessionOrigin::Restarted).await;
        let facts = supervisor.start_facts(&a.id).await.unwrap();
        let open_row = facts.open_session.clone().unwrap();
        assert_eq!(
            (open_row.origin, open_row.ready),
            (SessionOrigin::Restarted, false)
        );
        assert_eq!(facts.handoff_note, None);

        // The end never writes over a note that the row has. No method
        // writes a note into an open row, so the test writes it.
        sqlx::query("UPDATE sessions SET handoff_note = 'own note' WHERE vendor_session_id = 'v5'")
            .execute(&supervisor.writer)
            .await
            .unwrap();
        assert!(end(&a.id, "v5", true).await);
        assert_eq!(
            note_of(&supervisor, &a.id, "v5").await.as_deref(),
            Some("own note")
        );

        // With no ended row there is no note to keep.
        open(&b.id, "w1", SessionOrigin::Started).await;
        assert!(end(&b.id, "w1", true).await);
        assert_eq!(note_of(&supervisor, &b.id, "w1").await, None);
        assert_eq!(
            supervisor.start_facts(&b.id).await.unwrap().handoff_note,
            None
        );
    }

    /// #311 (`docs/design-m4.md`, section 13.1): `drop_handoff_note` clears
    /// only the note that `start_facts` gives, of its own member.
    #[tokio::test]
    async fn drop_handoff_note_clears_only_the_waiting_note() {
        let (_dir, _store, supervisor, a, b) = setup().await;
        let mut writer = supervisor.clone();
        let open = |member: &MemberId, vendor: &str, origin: SessionOrigin| {
            let (supervisor, member, vendor) =
                (supervisor.clone(), member.clone(), SessionId::from(vendor));
            async move {
                supervisor
                    .open_session(&member, &vendor, origin, Route::Subscription, 0)
                    .await
                    .unwrap()
            }
        };
        // No row at all: nothing to clear.
        assert!(!writer.drop_handoff_note(&a.id).await.unwrap());

        // A handoff whose note waits, with no open row (`HandoffEnded(Ok)`
        // in `error`), for both members.
        for (member, vendor) in [(&a.id, "v1"), (&b.id, "w1")] {
            let row = open(member, vendor, SessionOrigin::Started).await;
            supervisor
                .end_session_with_note(&row, "the note")
                .await
                .unwrap();
        }
        assert!(writer.drop_handoff_note(&a.id).await.unwrap());
        assert_eq!(
            supervisor.start_facts(&a.id).await.unwrap().handoff_note,
            None
        );
        assert_eq!(note_of(&supervisor, &a.id, "v1").await, None);
        // A repeat writes nothing; the other member keeps its note.
        assert!(!writer.drop_handoff_note(&a.id).await.unwrap());
        assert_eq!(
            supervisor
                .start_facts(&b.id)
                .await
                .unwrap()
                .handoff_note
                .as_deref(),
            Some("the note")
        );

        // The row of the new session opened and is not ready: the note still
        // waits, and the drop clears it.
        open(&b.id, "w2", SessionOrigin::Restarted).await;
        assert!(writer.drop_handoff_note(&b.id).await.unwrap());
        let facts = supervisor.start_facts(&b.id).await.unwrap();
        assert_eq!(facts.handoff_note, None);
        assert_eq!(
            facts.open_session.map(|open| (open.origin, open.ready)),
            Some((SessionOrigin::Restarted, false))
        );

        // A note that does not wait stays: the open row is ready (a later
        // drop after the first turn completed), or the open row is not
        // `restarted`.
        let row = open(&a.id, "v2", SessionOrigin::Started).await;
        supervisor
            .end_session_with_note(&row, "note 2")
            .await
            .unwrap();
        open(&a.id, "v3", SessionOrigin::Restarted).await;
        supervisor
            .mark_session_ready(&a.id, &SessionId::from("v3"))
            .await
            .unwrap();
        assert!(!writer.drop_handoff_note(&a.id).await.unwrap());
        assert_eq!(
            note_of(&supervisor, &a.id, "v2").await.as_deref(),
            Some("note 2")
        );
        let row = supervisor.open_session_of(&a.id).await.unwrap().unwrap().id;
        supervisor
            .end_session_with_note(&row, "note 3")
            .await
            .unwrap();
        open(&a.id, "v4", SessionOrigin::Started).await;
        assert!(!writer.drop_handoff_note(&a.id).await.unwrap());
        assert_eq!(
            note_of(&supervisor, &a.id, "v3").await.as_deref(),
            Some("note 3")
        );

        // Only the newest ended row counts: an older note is not the note
        // that waits.
        let row = supervisor.open_session_of(&a.id).await.unwrap().unwrap().id;
        supervisor.end_session(&row).await.unwrap();
        assert!(!writer.drop_handoff_note(&a.id).await.unwrap());
        assert_eq!(
            note_of(&supervisor, &a.id, "v3").await.as_deref(),
            Some("note 3")
        );
    }

    #[tokio::test]
    async fn a_turn_begins_gets_its_transcript_and_ends() {
        let (_dir, _store, supervisor, a, _b) = setup().await;
        let session = supervisor
            .open_session(
                &a.id,
                &SessionId::from("v"),
                SessionOrigin::Started,
                Route::Subscription,
                0,
            )
            .await
            .unwrap();
        let first = NewTurn {
            id: TurnId::from("turn-1"),
            member: a.id.clone(),
            session: session.clone(),
            trigger: TurnTrigger::Start,
            input: "the first turn".to_owned(),
        };
        supervisor.begin_turn(&first).await.unwrap();
        let error = supervisor.begin_turn(&first).await.unwrap_err();
        assert!(matches!(error, StoreError::Conflict(_)), "{error:?}");

        let events = [
            (TurnEventKind::Text, json!({"text": "hello"})),
            (
                TurnEventKind::ToolCall,
                json!({"tool": "send", "args": {"to": ["review"]}}),
            ),
            (TurnEventKind::ToolResult, json!({"ok": true})),
            (TurnEventKind::Error, json!({"message": "late"})),
        ];
        // Written out of order: the read gives `idx` order.
        for idx in [2_u32, 0, 3, 1] {
            let (kind, payload) = &events[idx as usize];
            supervisor
                .append_turn_event(&first.id, idx, *kind, payload)
                .await
                .unwrap();
        }
        let error = supervisor
            .append_turn_event(&first.id, 1, TurnEventKind::Text, &json!({}))
            .await
            .unwrap_err();
        assert!(matches!(error, StoreError::Conflict(_)), "{error:?}");
        let error = supervisor
            .append_turn_event(&TurnId::from("none"), 0, TurnEventKind::Text, &json!({}))
            .await
            .unwrap_err();
        assert!(matches!(error, StoreError::NotFound(_)), "{error:?}");

        let transcript = supervisor.turn_events(&first.id).await.unwrap();
        let expected: Vec<TurnEventRow> = events
            .iter()
            .enumerate()
            .map(|(idx, (kind, payload))| TurnEventRow {
                turn: first.id.clone(),
                idx: u32::try_from(idx).unwrap(),
                kind: *kind,
                payload: payload.clone(),
            })
            .collect();
        assert_eq!(transcript, expected);

        let turns = supervisor.turns_of(&a.id).await.unwrap();
        assert_eq!(turns.len(), 1);
        assert_eq!(
            (turns[0].state, turns[0].usage, turns[0].ended_at),
            (TurnState::Running, None, None)
        );
        assert_eq!(turns[0].input, "the first turn");
        assert_eq!(turns[0].trigger, TurnTrigger::Start);
        assert_eq!(turns[0].session, session);

        let usage = TurnUsage {
            context_tokens: 12_000,
            context_window: Some(200_000),
            input_tokens: 300,
            output_tokens: 40,
        };
        supervisor
            .end_turn(&first.id, StopReason::Completed, Some(&usage))
            .await
            .unwrap();
        let second = NewTurn {
            id: TurnId::from("turn-2"),
            trigger: TurnTrigger::Delivery,
            input: "the second turn".to_owned(),
            ..first.clone()
        };
        supervisor.begin_turn(&second).await.unwrap();
        supervisor
            .end_turn(&second.id, StopReason::Failed, None)
            .await
            .unwrap();

        let turns = supervisor.turns_of(&a.id).await.unwrap();
        let ids: Vec<&TurnId> = turns.iter().map(|turn| &turn.id).collect();
        assert_eq!(ids, vec![&first.id, &second.id]);
        assert_eq!(turns[0].state, TurnState::Completed);
        assert_eq!(turns[0].usage, Some(usage));
        assert!(turns[0].ended_at.is_some());
        assert_eq!(turns[1].state, TurnState::Failed);
        assert_eq!(turns[1].usage, None);
        assert_eq!(turns[1].trigger, TurnTrigger::Delivery);

        let error = supervisor
            .end_turn(&TurnId::from("none"), StopReason::Completed, None)
            .await
            .unwrap_err();
        assert!(matches!(error, StoreError::NotFound(_)), "{error:?}");
        let error = supervisor
            .begin_turn(&NewTurn {
                id: TurnId::from("turn-3"),
                session: SessionRowId::from("none"),
                ..first.clone()
            })
            .await
            .unwrap_err();
        assert!(matches!(error, StoreError::NotFound(_)), "{error:?}");
    }

    #[tokio::test]
    async fn close_open_turns_interrupts_only_the_running_turns() {
        let (_dir, _store, supervisor, a, b) = setup().await;
        let mut ids = Vec::new();
        for member in [&a, &b] {
            let session = supervisor
                .open_session(
                    &member.id,
                    &SessionId::from("v"),
                    SessionOrigin::Started,
                    Route::Subscription,
                    0,
                )
                .await
                .unwrap();
            for n in 0..2 {
                let id = TurnId::from(format!("{}-{n}", member.name));
                supervisor
                    .begin_turn(&NewTurn {
                        id: id.clone(),
                        member: member.id.clone(),
                        session: session.clone(),
                        trigger: TurnTrigger::Delivery,
                        input: String::new(),
                    })
                    .await
                    .unwrap();
                ids.push(id);
            }
        }
        // One turn of each member ended.
        supervisor
            .end_turn(&ids[0], StopReason::Completed, None)
            .await
            .unwrap();
        supervisor
            .end_turn(&ids[2], StopReason::Failed, None)
            .await
            .unwrap();

        assert_eq!(supervisor.close_open_turns().await.unwrap(), 2);
        let a_turns = supervisor.turns_of(&a.id).await.unwrap();
        let b_turns = supervisor.turns_of(&b.id).await.unwrap();
        let states: Vec<TurnState> = a_turns.iter().chain(&b_turns).map(|t| t.state).collect();
        assert_eq!(
            states,
            vec![
                TurnState::Completed,
                TurnState::Interrupted,
                TurnState::Failed,
                TurnState::Interrupted
            ]
        );
        assert!(a_turns.iter().chain(&b_turns).all(|t| t.ended_at.is_some()));
        assert_eq!(supervisor.close_open_turns().await.unwrap(), 0);
    }

    /// The `ended_at` of a session row.
    async fn session_ended_at(supervisor: &SupervisorStore, id: &SessionRowId) -> Option<i64> {
        sqlx::query_scalar("SELECT ended_at FROM sessions WHERE id = ?")
            .bind(id.as_str())
            .fetch_one(&supervisor.reader)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn end_session_keeps_the_first_ended_at() {
        let (_dir, _store, supervisor, a, _b) = setup().await;
        let id = supervisor
            .open_session(
                &a.id,
                &SessionId::from("v"),
                SessionOrigin::Started,
                Route::Subscription,
                0,
            )
            .await
            .unwrap();
        supervisor.end_session(&id).await.unwrap();
        let first = session_ended_at(&supervisor, &id).await.unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        supervisor.end_session(&id).await.unwrap();
        assert_eq!(session_ended_at(&supervisor, &id).await, Some(first));
    }

    #[tokio::test]
    async fn end_turn_keeps_the_first_end() {
        let (_dir, _store, supervisor, a, _b) = setup().await;
        let session = supervisor
            .open_session(
                &a.id,
                &SessionId::from("v"),
                SessionOrigin::Started,
                Route::Subscription,
                0,
            )
            .await
            .unwrap();
        let turn = NewTurn {
            id: TurnId::from("turn-1"),
            member: a.id.clone(),
            session,
            trigger: TurnTrigger::Delivery,
            input: String::new(),
        };
        supervisor.begin_turn(&turn).await.unwrap();
        let usage = TurnUsage {
            context_tokens: 10,
            context_window: Some(100),
            input_tokens: 3,
            output_tokens: 4,
        };
        supervisor
            .end_turn(&turn.id, StopReason::Completed, Some(&usage))
            .await
            .unwrap();
        let first = supervisor.turns_of(&a.id).await.unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));

        supervisor
            .end_turn(&turn.id, StopReason::Failed, None)
            .await
            .unwrap();
        assert_eq!(supervisor.turns_of(&a.id).await.unwrap(), first);
        // `close_open_turns` does not touch it either.
        assert_eq!(supervisor.close_open_turns().await.unwrap(), 0);
        assert_eq!(supervisor.turns_of(&a.id).await.unwrap(), first);
        assert_eq!(first[0].state, TurnState::Completed);
        assert_eq!(first[0].usage, Some(usage));
    }

    #[tokio::test]
    async fn the_reads_return_only_the_rows_of_the_member_or_the_turn() {
        let (_dir, _store, supervisor, a, b) = setup().await;
        for member in [&a, &b] {
            let session = supervisor
                .open_session(
                    &member.id,
                    &SessionId::from(format!("v-{}", member.name)),
                    SessionOrigin::Started,
                    Route::Subscription,
                    0,
                )
                .await
                .unwrap();
            let turn = NewTurn {
                id: TurnId::from(format!("turn-{}", member.name)),
                member: member.id.clone(),
                session,
                trigger: TurnTrigger::Delivery,
                input: member.name.clone(),
            };
            supervisor.begin_turn(&turn).await.unwrap();
            supervisor
                .append_turn_event(
                    &turn.id,
                    0,
                    TurnEventKind::Text,
                    &json!({"text": member.name}),
                )
                .await
                .unwrap();
        }
        let open = supervisor.open_session_of(&a.id).await.unwrap().unwrap();
        assert_eq!(open.member, a.id);
        assert_eq!(open.vendor, SessionId::from("v-impl"));
        let turns = supervisor.turns_of(&a.id).await.unwrap();
        let inputs: Vec<&str> = turns.iter().map(|turn| turn.input.as_str()).collect();
        assert_eq!(inputs, vec!["impl"]);
        let events = supervisor
            .turn_events(&TurnId::from("turn-review"))
            .await
            .unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].payload, json!({"text": "review"}));

        // A session that ended is not the open session.
        supervisor.end_session(&open.id).await.unwrap();
        assert_eq!(supervisor.open_session_of(&a.id).await.unwrap(), None);
        assert!(supervisor.open_session_of(&b.id).await.unwrap().is_some());
    }

    #[tokio::test]
    async fn a_usage_of_zero_is_a_usage() {
        let (_dir, _store, supervisor, a, _b) = setup().await;
        let session = supervisor
            .open_session(
                &a.id,
                &SessionId::from("v"),
                SessionOrigin::Started,
                Route::Subscription,
                0,
            )
            .await
            .unwrap();
        let turn = NewTurn {
            id: TurnId::from("turn-1"),
            member: a.id.clone(),
            session,
            trigger: TurnTrigger::Start,
            input: String::new(),
        };
        supervisor.begin_turn(&turn).await.unwrap();
        supervisor
            .end_turn(&turn.id, StopReason::Completed, Some(&TurnUsage::default()))
            .await
            .unwrap();
        let turns = supervisor.turns_of(&a.id).await.unwrap();
        assert_eq!(turns[0].usage, Some(TurnUsage::default()));
    }

    #[tokio::test]
    async fn turns_of_sorts_by_the_start_time_and_not_by_the_order_of_insertion() {
        let (_dir, _store, supervisor, a, _b) = setup().await;
        let session = supervisor
            .open_session(
                &a.id,
                &SessionId::from("v"),
                SessionOrigin::Started,
                Route::Subscription,
                0,
            )
            .await
            .unwrap();
        for (id, started_at) in [("turn-a", 30), ("turn-b", 10), ("turn-c", 20)] {
            let turn = NewTurn {
                id: TurnId::from(id),
                member: a.id.clone(),
                session: session.clone(),
                trigger: TurnTrigger::Delivery,
                input: String::new(),
            };
            supervisor.begin_turn(&turn).await.unwrap();
            sqlx::query("UPDATE turns SET started_at = ? WHERE id = ?")
                .bind(started_at)
                .bind(id)
                .execute(&supervisor.writer)
                .await
                .unwrap();
        }
        let ids: Vec<String> = supervisor
            .turns_of(&a.id)
            .await
            .unwrap()
            .into_iter()
            .map(|turn| turn.id.0)
            .collect();
        assert_eq!(ids, vec!["turn-b", "turn-c", "turn-a"]);
    }
}
