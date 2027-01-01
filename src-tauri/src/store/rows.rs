//! Row mapping by hand, and the small helpers of the store methods.
//!
//! Each `*_from_row` function reads one SQL row into one type of `model` or
//! of the store. A text that is not a value of its enum, a number out of the
//! range of its type, or JSON that does not parse gives
//! [`StoreError::Corrupt`]. The store never writes such a value.
//!
//! The `*_COLUMNS` macros give the column list of each `SELECT`, so that a
//! query stays a `&'static str` (`concat!`) and each query reads the same
//! columns as its mapper.

use std::str::FromStr;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sqlx::sqlite::SqliteRow;
use sqlx::{Row, Sqlite, SqlitePool, Transaction};

use super::StoreError;
use super::StoreResult;
use crate::model::{
    Approval, ApprovalId, CatchUp, ContextPolicy, ContextReport, ContextRevs,
    DEFAULT_COMPACT_THRESHOLD, Delivery, Hold, InputId, Member, MemberError, MemberId,
    MemberStatus, Message, PermissionId, ProviderId, QueuedContext, Room, RoomEvent, RoomEventKind,
    RoomId, RoomSettings, Route, RoutingDecision, Seq, SessionId, TurnId, UnixMillis,
    clamp_compact_threshold,
};

/// The columns of `rooms` that [`room_from_row`] reads.
macro_rules! room_columns {
    () => {
        "id, name, brief, repo_path, state, next_seq, created_at, base_branch, settings_json, \
         pause_reason, quiet, read_seq, turns_used, roster_rev, brief_rev, close_proposal_seq, \
         moderator_turns, full_auto"
    };
}

/// The columns of `members` that [`member_from_row`] reads.
macro_rules! member_columns {
    () => {
        "id, room_id, name, kind, role, is_moderator, provider, model, effort, prompt, \
         permission_preset, launch_env, cwd, state, status_json, joined_seq, removed_at, \
         worktree_path, branch, catch_up_json, seen_json, context_policy, compact_threshold, \
         prompt_rev, adopt_session, roster_at, replace_count, about"
    };
}

/// The columns of `approvals` that [`approval_from_row`] reads
/// (`docs/design-m3.md`, section 4.1).
macro_rules! approval_columns {
    () => {
        "id, member_id, room_id, turn_id, permission_id, tool, input_json, match_key, note, \
         state, remember, reason, created_at, answered_at, revoked_at, shell_line, unsandboxed, \
         rule_starts"
    };
}

/// The columns of `messages` (alias `m`) that [`message_from_row`] reads.
macro_rules! message_columns {
    () => {
        "m.room_id, m.seq, m.from_member, m.to_json, m.kind, m.body, m.reply_to, m.depth, \
         m.urgent, m.routing_state, m.sent_in_turn, m.created_at"
    };
}

/// The columns of `deliveries` (alias `d`) that [`delivery_from_row`] reads.
macro_rules! delivery_columns {
    () => {
        "d.room_id, d.seq, d.recipient, d.state, d.attempts, d.input_id, d.turn_id, \
         d.needs_routing, d.reflagged, d.routed_by, d.route_note"
    };
}

/// The columns of `routing_decisions` that [`decision_from_row`] reads.
macro_rules! decision_columns {
    () => {
        "room_id, seq, decided_by, action, to_json, note, decided_at, notice_seq"
    };
}

/// The columns of `room_events` that [`room_event_from_row`] reads.
macro_rules! room_event_columns {
    () => {
        "id, room_id, at_seq, type, payload_json, created_at"
    };
}

/// The columns of a join of `messages` (alias `m`) and `deliveries` (alias
/// `d`) that [`delivery_and_message_from_row`] reads. The delivery columns
/// have the prefix `d_`.
macro_rules! delivery_message_columns {
    () => {
        concat!(
            $crate::store::rows::message_columns!(),
            ", d.recipient AS d_recipient, d.state AS d_state, d.attempts AS d_attempts, \
             d.input_id AS d_input_id, d.turn_id AS d_turn_id, \
             d.needs_routing AS d_needs_routing, d.reflagged AS d_reflagged, \
             d.routed_by AS d_routed_by, d.route_note AS d_route_note"
        )
    };
}

pub(super) use approval_columns;
pub(super) use {
    decision_columns, delivery_columns, delivery_message_columns, member_columns, message_columns,
    room_columns, room_event_columns,
};

/// The part of a [`MemberStatus`] in `members.status_json`. The state has its
/// own column. A field with no value is not written, so a plain status is
/// `{}`, the default of the column.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct StatusJson {
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<MemberError>,
    #[serde(skip_serializing_if = "Option::is_none")]
    route: Option<Route>,
    /// M2. An M1 row has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    hold: Option<Hold>,
    /// M3. An M1 or M2 row has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    context: Option<ContextReport>,
    /// M3. An M1 or M2 row has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    queued: Option<QueuedContext>,
    /// Issue #500. A row of an earlier version has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    process_preset: Option<crate::model::PermissionPreset>,
}

/// The time now, in milliseconds since the Unix epoch. A clock before the
/// epoch gives 0.
pub(super) fn now_millis() -> UnixMillis {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// Starts a write transaction with `BEGIN IMMEDIATE`. The transaction takes
/// the write lock at its start, so a transaction that reads first cannot fail
/// with `SQLITE_BUSY_SNAPSHOT` at its first write. In the app the write pool
/// has one connection, but a second process on the same file is possible.
pub(super) async fn begin_write(
    pool: &SqlitePool,
) -> Result<Transaction<'static, Sqlite>, sqlx::Error> {
    pool.begin_with("BEGIN IMMEDIATE").await
}

/// Maps an error of a write. A unique constraint gives
/// [`StoreError::Conflict`] with the text of `conflict`. A foreign key gives
/// [`StoreError::NotFound`] with the text of `missing`. Each other error is
/// [`StoreError::Database`].
pub(super) fn write_error(
    error: sqlx::Error,
    conflict: impl FnOnce() -> String,
    missing: impl FnOnce() -> String,
) -> StoreError {
    let kind = error
        .as_database_error()
        .map(|db| (db.is_unique_violation(), db.is_foreign_key_violation()));
    match kind {
        Some((true, _)) => StoreError::Conflict(conflict()),
        Some((_, true)) => StoreError::NotFound(missing()),
        _ => StoreError::Database(error),
    }
}

/// A count of rows as a `u32`. A count that does not fit gives `u32::MAX`.
pub(super) fn count(rows: u64) -> u32 {
    u32::try_from(rows).unwrap_or(u32::MAX)
}

/// A token count for an `INTEGER` column. SQLite has signed 64-bit integers.
/// A count above `i64::MAX` cannot occur, and is written as `i64::MAX`.
pub(super) fn tokens_to_sql(tokens: u64) -> i64 {
    i64::try_from(tokens).unwrap_or(i64::MAX)
}

/// Reads one column.
fn get<'r, T>(row: &'r SqliteRow, column: &str) -> StoreResult<T>
where
    T: sqlx::Decode<'r, sqlx::Sqlite> + sqlx::Type<sqlx::Sqlite>,
{
    row.try_get(column).map_err(StoreError::Database)
}

/// Reads a text column into an enum.
pub(super) fn get_enum<T>(row: &SqliteRow, column: &str) -> StoreResult<T>
where
    T: FromStr,
    T::Err: std::fmt::Display,
{
    let text: String = get(row, column)?;
    text.parse()
        .map_err(|error| StoreError::Corrupt(format!("{column}: {error}")))
}

/// Reads a nullable text column into an enum.
pub(super) fn get_opt_enum<T>(row: &SqliteRow, column: &str) -> StoreResult<Option<T>>
where
    T: FromStr,
    T::Err: std::fmt::Display,
{
    let text: Option<String> = get(row, column)?;
    text.map(|text| {
        text.parse()
            .map_err(|error| StoreError::Corrupt(format!("{column}: {error}")))
    })
    .transpose()
}

/// Reads an integer column into a `u32`.
pub(super) fn get_u32(row: &SqliteRow, column: &str) -> StoreResult<u32> {
    let value: i64 = get(row, column)?;
    to_u32(value, column)
}

/// Reads a nullable integer column into a `u32`.
pub(super) fn get_opt_u32(row: &SqliteRow, column: &str) -> StoreResult<Option<u32>> {
    let value: Option<i64> = get(row, column)?;
    value.map(|value| to_u32(value, column)).transpose()
}

/// Reads a nullable integer column into a `u64`.
pub(super) fn get_opt_u64(row: &SqliteRow, column: &str) -> StoreResult<Option<u64>> {
    let value: Option<i64> = get(row, column)?;
    value
        .map(|value| {
            u64::try_from(value)
                .map_err(|_| StoreError::Corrupt(format!("{column}: {value} is negative")))
        })
        .transpose()
}

fn to_u32(value: i64, column: &str) -> StoreResult<u32> {
    u32::try_from(value)
        .map_err(|_| StoreError::Corrupt(format!("{column}: {value} is not a valid u32")))
}

/// Reads a text column.
pub(super) fn get_text(row: &SqliteRow, column: &str) -> StoreResult<String> {
    get(row, column)
}

/// Reads a nullable text column.
pub(super) fn get_opt_text(row: &SqliteRow, column: &str) -> StoreResult<Option<String>> {
    get(row, column)
}

/// Reads an integer column.
pub(super) fn get_i64(row: &SqliteRow, column: &str) -> StoreResult<i64> {
    get(row, column)
}

/// Reads a nullable integer column.
pub(super) fn get_opt_i64(row: &SqliteRow, column: &str) -> StoreResult<Option<i64>> {
    get(row, column)
}

/// Parses a JSON column.
pub(super) fn parse_json<T: serde::de::DeserializeOwned>(
    text: &str,
    column: &str,
) -> StoreResult<T> {
    serde_json::from_str(text).map_err(|error| StoreError::Corrupt(format!("{column}: {error}")))
}

/// Writes a value as JSON for a column.
pub(super) fn to_json<T: Serialize + ?Sized>(value: &T, column: &str) -> StoreResult<String> {
    serde_json::to_string(value)
        .map_err(|error| StoreError::Corrupt(format!("{column}: cannot encode: {error}")))
}

/// The `status_json` text of a status.
pub(super) fn status_json(status: &MemberStatus) -> StoreResult<String> {
    to_json(
        &StatusJson {
            error: status.error.clone(),
            route: status.route,
            hold: status.hold,
            context: status.context,
            queued: status.queued,
            process_preset: status.process_preset,
        },
        "status_json",
    )
}

/// The `settings_json` text of room settings.
pub(super) fn settings_json(settings: &RoomSettings) -> StoreResult<String> {
    to_json(settings, "settings_json")
}

/// A row of `rooms` ([`room_columns`]).
pub(super) fn room_from_row(row: &SqliteRow) -> StoreResult<Room> {
    Ok(Room {
        id: RoomId(get_text(row, "id")?),
        name: get_text(row, "name")?,
        brief: get_text(row, "brief")?,
        repo_path: get_opt_text(row, "repo_path")?,
        state: get_enum(row, "state")?,
        next_seq: get_i64(row, "next_seq")?,
        created_at: get_i64(row, "created_at")?,
        base_branch: get_opt_text(row, "base_branch")?,
        settings: parse_json(&get_text(row, "settings_json")?, "settings_json")?,
        pause_reason: get_opt_enum(row, "pause_reason")?,
        quiet: get::<bool>(row, "quiet")?,
        read_seq: get_i64(row, "read_seq")?,
        turns_used: get_u32(row, "turns_used")?,
        roster_rev: get_u32(row, "roster_rev")?,
        brief_rev: get_u32(row, "brief_rev")?,
        close_proposal: get_opt_i64(row, "close_proposal_seq")?,
        moderator_turns: get_u32(row, "moderator_turns")?,
        full_auto: get::<bool>(row, "full_auto")?,
    })
}

/// A row of `members` ([`member_columns`]).
pub(super) fn member_from_row(row: &SqliteRow) -> StoreResult<Member> {
    let status: StatusJson = parse_json(&get_text(row, "status_json")?, "status_json")?;
    let is_moderator = get::<bool>(row, "is_moderator")?;
    // `docs/design-m3.md`, section 4.1: an M1 or M2 row has `NULL` in both
    // columns. The threshold is `REAL`: round it and clamp it to the range.
    let context_policy = get_opt_enum::<ContextPolicy>(row, "context_policy")?
        .unwrap_or_else(|| ContextPolicy::default_for(is_moderator));
    let compact_threshold = get::<Option<f64>>(row, "compact_threshold")?
        .map_or(DEFAULT_COMPACT_THRESHOLD, clamp_compact_threshold);
    Ok(Member {
        id: MemberId(get_text(row, "id")?),
        room_id: RoomId(get_text(row, "room_id")?),
        name: get_text(row, "name")?,
        kind: get_enum(row, "kind")?,
        role: get_text(row, "role")?,
        about: get_text(row, "about")?,
        is_moderator,
        provider: get_opt_text(row, "provider")?.map(ProviderId),
        model: get_opt_text(row, "model")?,
        effort: get_opt_enum(row, "effort")?,
        prompt: get_text(row, "prompt")?,
        permission_preset: get_opt_enum(row, "permission_preset")?,
        launch_env: get_enum(row, "launch_env")?,
        cwd: get_opt_text(row, "cwd")?,
        status: MemberStatus {
            state: get_enum(row, "state")?,
            error: status.error,
            route: status.route,
            hold: status.hold,
            context: status.context,
            queued: status.queued,
            process_preset: status.process_preset,
        },
        joined_seq: get_i64(row, "joined_seq")?,
        removed_at: get_opt_i64(row, "removed_at")?,
        worktree_path: get_opt_text(row, "worktree_path")?,
        branch: get_opt_text(row, "branch")?,
        catch_up: parse_json::<CatchUp>(&get_text(row, "catch_up_json")?, "catch_up_json")?,
        seen: parse_json::<ContextRevs>(&get_text(row, "seen_json")?, "seen_json")?,
        context_policy,
        compact_threshold,
        prompt_rev: get_u32(row, "prompt_rev")?,
        adopt_session: get_opt_text(row, "adopt_session")?.map(SessionId),
        roster_at: get_u32(row, "roster_at")?,
        replace_count: get_u32(row, "replace_count")?,
    })
}

/// A row of `approvals` ([`approval_columns`]).
pub(super) fn approval_from_row(row: &SqliteRow) -> StoreResult<Approval> {
    Ok(Approval {
        id: ApprovalId(get_text(row, "id")?),
        member_id: MemberId(get_text(row, "member_id")?),
        room_id: RoomId(get_text(row, "room_id")?),
        turn_id: get_opt_text(row, "turn_id")?.map(TurnId),
        permission_id: PermissionId(get_text(row, "permission_id")?),
        tool: get_text(row, "tool")?,
        input_json: get_text(row, "input_json")?,
        match_key: get_text(row, "match_key")?,
        note: get_opt_text(row, "note")?,
        state: get_enum(row, "state")?,
        remember: get::<bool>(row, "remember")?,
        reason: get_opt_text(row, "reason")?,
        created_at: get_i64(row, "created_at")?,
        answered_at: get_opt_i64(row, "answered_at")?,
        revoked_at: get_opt_i64(row, "revoked_at")?,
        shell_line: get_opt_text(row, "shell_line")?,
        unsandboxed: get::<bool>(row, "unsandboxed")?,
        rule_starts: get_opt_text(row, "rule_starts")?
            .map(|text| parse_json(&text, "rule_starts"))
            .transpose()?,
    })
}

/// A row of `messages` ([`message_columns`]).
pub(super) fn message_from_row(row: &SqliteRow) -> StoreResult<Message> {
    Ok(Message {
        room_id: RoomId(get_text(row, "room_id")?),
        seq: get_i64(row, "seq")?,
        from: MemberId(get_text(row, "from_member")?),
        to: parse_json(&get_text(row, "to_json")?, "to_json")?,
        kind: get_enum(row, "kind")?,
        body: get_text(row, "body")?,
        reply_to: get_opt_i64(row, "reply_to")?,
        depth: get_u32(row, "depth")?,
        urgent: get::<bool>(row, "urgent")?,
        routing_state: get_enum(row, "routing_state")?,
        sent_in_turn: get_opt_text(row, "sent_in_turn")?.map(TurnId),
        created_at: get_i64(row, "created_at")?,
    })
}

/// A row of `deliveries` ([`delivery_columns`]).
pub(super) fn delivery_from_row(row: &SqliteRow) -> StoreResult<Delivery> {
    Ok(Delivery {
        room_id: RoomId(get_text(row, "room_id")?),
        seq: get_i64(row, "seq")?,
        recipient: MemberId(get_text(row, "recipient")?),
        state: get_enum(row, "state")?,
        attempts: get_u32(row, "attempts")?,
        input_id: get_opt_text(row, "input_id")?.map(InputId),
        turn_id: get_opt_text(row, "turn_id")?.map(TurnId),
        needs_routing: get::<bool>(row, "needs_routing")?,
        reflagged: get::<bool>(row, "reflagged")?,
        routed_by: get_opt_text(row, "routed_by")?.map(MemberId),
        route_note: get_opt_text(row, "route_note")?,
    })
}

/// A row of a join of `messages` and `deliveries`
/// ([`delivery_message_columns`]).
pub(super) fn delivery_and_message_from_row(row: &SqliteRow) -> StoreResult<(Delivery, Message)> {
    let message = message_from_row(row)?;
    let delivery = Delivery {
        room_id: message.room_id.clone(),
        seq: message.seq,
        recipient: MemberId(get_text(row, "d_recipient")?),
        state: get_enum(row, "d_state")?,
        attempts: get_u32(row, "d_attempts")?,
        input_id: get_opt_text(row, "d_input_id")?.map(InputId),
        turn_id: get_opt_text(row, "d_turn_id")?.map(TurnId),
        needs_routing: get::<bool>(row, "d_needs_routing")?,
        reflagged: get::<bool>(row, "d_reflagged")?,
        routed_by: get_opt_text(row, "d_routed_by")?.map(MemberId),
        route_note: get_opt_text(row, "d_route_note")?,
    };
    Ok((delivery, message))
}

/// A row of `routing_decisions` ([`decision_columns`]).
pub(super) fn decision_from_row(row: &SqliteRow) -> StoreResult<RoutingDecision> {
    Ok(RoutingDecision {
        room_id: RoomId(get_text(row, "room_id")?),
        seq: get_i64(row, "seq")?,
        decided_by: MemberId(get_text(row, "decided_by")?),
        action: get_enum(row, "action")?,
        to: parse_json(&get_text(row, "to_json")?, "to_json")?,
        note: get_opt_text(row, "note")?,
        decided_at: get_i64(row, "decided_at")?,
        notice_seq: get_opt_i64(row, "notice_seq")?,
    })
}

/// The `payload_json` text of a room event: each field of the kind but its
/// tag. The tag goes to the column `type`.
pub(super) fn room_event_payload(kind: &RoomEventKind) -> StoreResult<String> {
    let value = serde_json::to_value(kind)
        .map_err(|error| StoreError::Corrupt(format!("payload_json: cannot encode: {error}")))?;
    let serde_json::Value::Object(mut fields) = value else {
        return Err(StoreError::Corrupt(
            "payload_json: a room event is not a JSON object".to_owned(),
        ));
    };
    fields.remove("type");
    to_json(&fields, "payload_json")
}

/// A row of `room_events` ([`room_event_columns`]). The column `type` is the
/// tag of the kind, and `payload_json` holds the other fields.
pub(super) fn room_event_from_row(row: &SqliteRow) -> StoreResult<RoomEvent> {
    let mut fields: serde_json::Map<String, serde_json::Value> =
        parse_json(&get_text(row, "payload_json")?, "payload_json")?;
    fields.insert(
        "type".to_owned(),
        serde_json::Value::String(get_text(row, "type")?),
    );
    let kind = serde_json::from_value(serde_json::Value::Object(fields))
        .map_err(|error| StoreError::Corrupt(format!("room_events.type: {error}")))?;
    Ok(RoomEvent {
        id: get_i64(row, "id")?,
        room_id: RoomId(get_text(row, "room_id")?),
        at_seq: get_i64(row, "at_seq")?,
        kind,
        created_at: get_i64(row, "created_at")?,
    })
}

/// The `(seq, recipient)` pair of a row.
pub(super) fn seq_and_member_from_row(row: &SqliteRow) -> StoreResult<(Seq, MemberId)> {
    Ok((get_i64(row, "seq")?, MemberId(get_text(row, "recipient")?)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{MemberErrorKind, MemberState};

    #[test]
    fn a_plain_status_writes_the_default_of_the_column() {
        let json = status_json(&MemberStatus::new(MemberState::Idle)).unwrap();
        assert_eq!(json, "{}");
    }

    #[test]
    fn status_json_keeps_the_error_and_the_route() {
        let status = MemberStatus {
            process_preset: None,
            state: MemberState::Error,
            error: Some(MemberError {
                kind: MemberErrorKind::LoginNeeded,
                message: "log in".to_owned(),
            }),
            route: Some(Route::Subscription),
            hold: None,
            context: None,
            queued: None,
        };
        let json = status_json(&status).unwrap();
        let back: StatusJson = parse_json(&json, "status_json").unwrap();
        assert_eq!(back.error, status.error);
        assert_eq!(back.route, status.route);
        assert!(!json.contains("state"), "{json}");
    }

    #[test]
    fn json_that_does_not_parse_is_corrupt() {
        let result: StoreResult<StatusJson> = parse_json("{", "status_json");
        assert!(
            matches!(result, Err(StoreError::Corrupt(text)) if text.starts_with("status_json"))
        );
    }

    #[test]
    fn now_millis_is_after_the_year_2020() {
        assert!(now_millis() > 1_577_836_800_000);
    }

    #[test]
    fn numbers_out_of_range_are_corrupt_or_saturate() {
        assert!(matches!(to_u32(-1, "depth"), Err(StoreError::Corrupt(_))));
        assert_eq!(to_u32(7, "depth").unwrap(), 7);
        assert_eq!(count(u64::MAX), u32::MAX);
        assert_eq!(tokens_to_sql(u64::MAX), i64::MAX);
        assert_eq!(tokens_to_sql(5), 5);
    }

    #[tokio::test]
    async fn a_write_transaction_takes_the_write_lock_at_its_start() {
        use sqlx::Connection;
        use sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(super::super::DATABASE_FILE);
        let store = super::super::Store::open(&path).await.unwrap();
        // A second connection, as of a second process, that does not wait for
        // a lock.
        let mut other = SqliteConnection::connect_with(
            &SqliteConnectOptions::new()
                .filename(&path)
                .busy_timeout(std::time::Duration::ZERO),
        )
        .await
        .unwrap();

        let tx = begin_write(&store.writer).await.unwrap();
        // The transaction has not read or written yet, but it holds the lock.
        let blocked = sqlx::query("INSERT INTO app_meta (key, value) VALUES ('k', 'v')")
            .execute(&mut other)
            .await;
        assert!(blocked.is_err(), "the second writer must wait for the lock");
        tx.rollback().await.unwrap();

        sqlx::query("INSERT INTO app_meta (key, value) VALUES ('k', 'v')")
            .execute(&mut other)
            .await
            .unwrap();
        other.close().await.unwrap();
        store.close().await;
    }
}
