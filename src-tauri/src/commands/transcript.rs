//! The history of an agent for the view "Agents" of a room (PRD 11.5;
//! `docs/design-agent-view.md`, section 4.1; `docs/design-m3.md`, section
//! 13.1). Each command reads the store, but for `send_open_part` (#493): only
//! the actor of the member has the text that has no row yet.

use tauri::State;

use super::support::{ready, store_error, supervisor_error};
use crate::error::{CommandError, ErrorKind};
use crate::model::{
    AgentHeader, Member, MemberId, MemberKind, MemberView, TranscriptEvent, TranscriptTurn,
    TurnEventKind, TurnId,
};
use crate::state::{Core, CoreState};
use crate::store::{StoreError, TurnCursor, TurnEventRow, TurnPage};
use crate::supervisor::SupervisorError;

/// The most turns of one page.
pub const TRANSCRIPT_PAGE_LIMIT: u32 = 50;

/// The error text of a member that is not an agent of a room that exists.
pub const NOT_AN_AGENT: &str = "this member is not an agent of a room";

/// The last turns of a member before `before_turn_id`, newest last.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn read_transcript(
    core: State<'_, CoreState>,
    member_id: MemberId,
    before_turn_id: Option<TurnId>,
    limit: Option<u32>,
    result_preview_bytes: Option<u32>,
) -> Result<Vec<TranscriptTurn>, CommandError> {
    read_transcript_with(
        &*ready(&core, "read_transcript").await?,
        member_id,
        before_turn_id,
        limit,
        result_preview_bytes,
    )
    .await
}

/// The body of [`read_transcript`]. At most [`TRANSCRIPT_PAGE_LIMIT`] turns.
/// Phone issue 0.2 (`docs/design-phone.md`, section 6.5): each tool result
/// has at most `result_preview_bytes` bytes ([`preview_bytes`]).
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn read_transcript_with(
    core: &Core,
    member_id: MemberId,
    before_turn_id: Option<TurnId>,
    limit: Option<u32>,
    result_preview_bytes: Option<u32>,
) -> Result<Vec<TranscriptTurn>, CommandError> {
    const COMMAND: &str = "read_transcript";
    tracing::debug!(command = COMMAND, member = %member_id, "command");
    let limit = limit
        .unwrap_or(TRANSCRIPT_PAGE_LIMIT)
        .clamp(1, TRANSCRIPT_PAGE_LIMIT);
    let preview = preview_bytes(result_preview_bytes);
    // #459 (`docs/design-agent-view.md`, section 4.1): the page of
    // `Store::turns_from`, with `session_start`.
    let cursor = before_turn_id.map_or(TurnCursor::Newest, TurnCursor::Before);
    let turns = core
        .store()
        .turns_map(&member_id, &cursor, limit, 0, None, |row| {
            transcript_event(row, preview)
        })
        .await
        .map_err(|error| store_error(COMMAND, error))?;
    Ok(turns.into_iter().map(transcript_turn).collect())
}

/// #490: the most bytes of a tool result in the rows of [`read_transcript`]
/// and of [`read_turn`]. A page holds up to 50 turns with each of their rows,
/// and a stored result can have 256 KiB. A longer result has its first part,
/// a line with the count of the missing bytes, and `cut_bytes`.
/// [`read_turn_row`] gives the whole result.
pub const RESULT_PREVIEW_BYTES: usize = 16 * 1024;

/// Phone issue 0.2 (`docs/design-phone.md`, section 6.5): the bytes of a
/// tool result in a page for the optional argument `resultPreviewBytes` of
/// [`read_transcript`] and [`read_turn`]. No value gives
/// [`RESULT_PREVIEW_BYTES`], the default of today; a larger value also gives
/// it. The phone asks for 2 KiB.
pub fn preview_bytes(result_preview_bytes: Option<u32>) -> usize {
    result_preview_bytes.map_or(RESULT_PREVIEW_BYTES, |bytes| {
        usize::try_from(bytes).map_or(RESULT_PREVIEW_BYTES, |bytes| {
            bytes.min(RESULT_PREVIEW_BYTES)
        })
    })
}

/// The view of one row for a page: a long tool result is cut to `preview`
/// bytes ([`preview_bytes`]). The supervisor redacted the stored text, so
/// the cut can only split the mark of a token, never a token.
fn transcript_event(mut row: TurnEventRow, preview: usize) -> TranscriptEvent {
    let mut cut_bytes = None;
    if row.kind == TurnEventKind::ToolResult
        && let Some(serde_json::Value::String(summary)) = row.payload.get_mut("summary")
        && summary.len() > preview
    {
        let mut end = preview;
        while !summary.is_char_boundary(end) {
            end -= 1;
        }
        let missing = summary.len() - end;
        summary.truncate(end);
        summary.push_str(&format!("\n[{missing} more bytes]"));
        cut_bytes = Some(u32::try_from(missing).unwrap_or(u32::MAX));
    }
    TranscriptEvent {
        idx: row.idx,
        kind: row.kind,
        payload: row.payload.to_string(),
        cut_bytes,
    }
}

/// #490: one whole row of a turn of `member_id`, for a row of a page with
/// `cut_bytes`.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn read_turn_row(
    core: State<'_, CoreState>,
    member_id: MemberId,
    turn_id: TurnId,
    idx: u32,
) -> Result<TranscriptEvent, CommandError> {
    read_turn_row_with(
        &*ready(&core, "read_turn_row").await?,
        member_id,
        turn_id,
        idx,
    )
    .await
}

/// The error text of [`read_turn_row`] for a turn or a row that the member
/// does not have.
pub const NO_SUCH_ROW: &str = "this row is not a row of this agent";

/// The body of [`read_turn_row`].
///
/// # Errors
///
/// Returns a [`CommandError`]: `invalid` when the member has no such row.
pub async fn read_turn_row_with(
    core: &Core,
    member_id: MemberId,
    turn_id: TurnId,
    idx: u32,
) -> Result<TranscriptEvent, CommandError> {
    const COMMAND: &str = "read_turn_row";
    tracing::debug!(command = COMMAND, member = %member_id, turn = %turn_id, idx, "command");
    let no_row = || CommandError::new(ErrorKind::Invalid, NO_SUCH_ROW);
    let to_idx = idx.checked_add(1).ok_or_else(no_row)?;
    let pages = core
        .store()
        .turns_from(&member_id, &TurnCursor::At(turn_id), 1, idx, Some(to_idx))
        .await
        .map_err(|error| match error {
            StoreError::NotFound(_) => no_row(),
            other => store_error(COMMAND, other),
        })?;
    pages
        .into_iter()
        .flat_map(|page| page.events)
        .next()
        .map(|row| TranscriptEvent {
            idx: row.idx,
            kind: row.kind,
            payload: row.payload.to_string(),
            cut_bytes: None,
        })
        .ok_or_else(no_row)
}

/// The view of one turn page of the store.
fn transcript_turn(page: TurnPage<TranscriptEvent>) -> TranscriptTurn {
    let TurnPage {
        turn,
        session_start,
        events,
    } = page;
    TranscriptTurn {
        id: turn.id,
        trigger: turn.trigger,
        state: turn.state,
        input: turn.input,
        context_tokens: turn.usage.map(|usage| usage.context_tokens),
        input_tokens: turn.usage.map(|usage| usage.input_tokens),
        output_tokens: turn.usage.map(|usage| usage.output_tokens),
        started_at: turn.started_at,
        ended_at: turn.ended_at,
        events,
        session_start,
    }
}

/// The member row of an agent of a room that exists, also a removed agent
/// (its history stays). The moderator is an agent.
///
/// # Errors
///
/// Returns a [`CommandError`]: `invalid` for each other member.
pub async fn agent_member_with(
    core: &Core,
    command: &'static str,
    member_id: &MemberId,
) -> Result<Member, CommandError> {
    let member = core
        .store()
        .member(member_id)
        .await
        .map_err(|error| store_error(command, error))?;
    match member {
        Some(member) if member.kind == MemberKind::Agent => Ok(member),
        _ => {
            tracing::debug!(command, member = %member_id, "not an agent");
            Err(CommandError::new(ErrorKind::Invalid, NOT_AN_AGENT))
        }
    }
}

/// The agent and its room (`docs/design-agent-view.md`, section 4.1).
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn get_agent(
    core: State<'_, CoreState>,
    member_id: MemberId,
) -> Result<AgentHeader, CommandError> {
    get_agent_with(&*ready(&core, "get_agent").await?, member_id).await
}

/// The body of [`get_agent`]. The room, its members and their pending counts
/// come from one read transaction (`Store::room_snapshot`).
///
/// # Errors
///
/// Returns a [`CommandError`]: `invalid` when the member is not an agent of
/// a room that exists.
pub async fn get_agent_with(core: &Core, member_id: MemberId) -> Result<AgentHeader, CommandError> {
    const COMMAND: &str = "get_agent";
    tracing::debug!(command = COMMAND, member = %member_id, "command");
    let member = agent_member_with(core, COMMAND, &member_id).await?;
    let snapshot = core
        .store()
        .room_snapshot(&member.room_id)
        .await
        .map_err(|error| store_error(COMMAND, error))?;
    let Some(rows) = snapshot else {
        return Err(CommandError::new(ErrorKind::Invalid, NOT_AN_AGENT));
    };
    // The row of the snapshot: the same point in time as the room.
    let Some(member) = rows.members.iter().find(|row| row.id == member_id) else {
        return Err(CommandError::new(ErrorKind::Invalid, NOT_AN_AGENT));
    };
    let pending = rows
        .pending
        .iter()
        .find_map(|(id, count)| (*id == member_id).then_some(*count))
        .unwrap_or(0);
    Ok(AgentHeader {
        member: MemberView::from_member(member, pending),
        room_id: rows.room.id,
        room_name: rows.room.name,
        room_state: rows.room.state,
    })
}

/// One turn of `member_id` with only the rows with `idx > after_idx` (each
/// row when `None`; `docs/design-agent-view.md`, section 4.1).
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn read_turn(
    core: State<'_, CoreState>,
    member_id: MemberId,
    turn_id: TurnId,
    after_idx: Option<u32>,
    result_preview_bytes: Option<u32>,
) -> Result<TranscriptTurn, CommandError> {
    read_turn_with(
        &*ready(&core, "read_turn").await?,
        member_id,
        turn_id,
        after_idx,
        result_preview_bytes,
    )
    .await
}

/// #493: the actor of the member sends the text that the agent writes now, from
/// its start, as one `member://activity` with `whole`. The view "Agents" calls
/// it when it opens in the middle of a turn (`docs/design-agent-view.md`,
/// section 4.2).
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn send_open_part(
    core: State<'_, CoreState>,
    member_id: MemberId,
) -> Result<(), CommandError> {
    send_open_part_with(&*ready(&core, "send_open_part").await?, member_id).await
}

/// The body of [`send_open_part`]. A member with no turn has no open text: the
/// answer is `Ok`, and no activity comes.
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn send_open_part_with(core: &Core, member_id: MemberId) -> Result<(), CommandError> {
    const COMMAND: &str = "send_open_part";
    tracing::debug!(command = COMMAND, member = %member_id, "command");
    match core.supervisors().send_open_part(member_id).await {
        Ok(()) | Err(SupervisorError::UnknownMember(_) | SupervisorError::NotRunning) => Ok(()),
        Err(error) => Err(supervisor_error(COMMAND, error)),
    }
}

/// The error text of a turn that is not a turn of the member, or that the
/// supervisor did not write yet.
pub const NO_SUCH_TURN: &str = "this turn is not a turn of this agent";

/// The body of [`read_turn`]. Phone issue 0.2: each tool result has at most
/// `result_preview_bytes` bytes ([`preview_bytes`]).
///
/// # Errors
///
/// Returns a [`CommandError`]: `invalid` when the turn row is not a turn of
/// the member (also when it is not written yet).
pub async fn read_turn_with(
    core: &Core,
    member_id: MemberId,
    turn_id: TurnId,
    after_idx: Option<u32>,
    result_preview_bytes: Option<u32>,
) -> Result<TranscriptTurn, CommandError> {
    const COMMAND: &str = "read_turn";
    tracing::debug!(command = COMMAND, member = %member_id, turn = %turn_id, "command");
    // `idx > after_idx`. No row has the index `u32::MAX + 1`, so a cursor
    // at `u32::MAX` gives no row.
    let (from_idx, to_idx) = match after_idx {
        None => (0, None),
        Some(after) => match after.checked_add(1) {
            Some(from) => (from, None),
            None => (0, Some(0)),
        },
    };
    let pages = core
        .store()
        .turns_map(
            &member_id,
            &TurnCursor::At(turn_id),
            1,
            from_idx,
            to_idx,
            |row| transcript_event(row, preview_bytes(result_preview_bytes)),
        )
        .await
        .map_err(|error| match error {
            StoreError::NotFound(detail) => {
                tracing::debug!(command = COMMAND, %detail, "no such turn");
                CommandError::new(ErrorKind::Invalid, NO_SUCH_TURN)
            }
            other => store_error(COMMAND, other),
        })?;
    pages
        .into_iter()
        .next()
        .map(transcript_turn)
        .ok_or_else(|| CommandError::new(ErrorKind::Invalid, NO_SUCH_TURN))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn result_row(summary: &str) -> TurnEventRow {
        TurnEventRow {
            turn: TurnId::from("t1"),
            idx: 3,
            kind: TurnEventKind::ToolResult,
            payload: serde_json::json!({ "summary": summary }),
        }
    }

    #[test]
    fn the_preview_is_16_kib_by_default_and_never_more() {
        assert_eq!(preview_bytes(None), RESULT_PREVIEW_BYTES);
        assert_eq!(preview_bytes(Some(2048)), 2048);
        assert_eq!(preview_bytes(Some(0)), 0);
        assert_eq!(preview_bytes(Some(u32::MAX)), RESULT_PREVIEW_BYTES);
    }

    #[test]
    fn a_tool_result_is_cut_to_the_preview_and_says_the_missing_bytes() {
        let long = "x".repeat(5000);
        let cut = transcript_event(result_row(&long), preview_bytes(Some(2048)));
        assert_eq!(cut.cut_bytes, Some(5000 - 2048));
        let payload: serde_json::Value = serde_json::from_str(&cut.payload).unwrap();
        let summary = payload["summary"].as_str().unwrap();
        assert!(summary.starts_with(&"x".repeat(2048)));
        assert!(summary.ends_with("\n[2952 more bytes]"), "{summary}");

        // The default of today keeps a result of 5000 bytes whole.
        let whole = transcript_event(result_row(&long), preview_bytes(None));
        assert_eq!(whole.cut_bytes, None);
        let payload: serde_json::Value = serde_json::from_str(&whole.payload).unwrap();
        assert_eq!(payload["summary"].as_str().unwrap(), long);
    }

    #[test]
    fn the_cut_keeps_a_whole_character() {
        // Each "é" has 2 bytes: a preview of 3 bytes keeps one of them.
        let text = "é".repeat(10);
        let cut = transcript_event(result_row(&text), 3);
        assert_eq!(cut.cut_bytes, Some(18));
        let payload: serde_json::Value = serde_json::from_str(&cut.payload).unwrap();
        assert!(payload["summary"].as_str().unwrap().starts_with("é\n["));
    }
}
