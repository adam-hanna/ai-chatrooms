//! The history of an agent for the view "Agents" of a room (PRD 11.5;
//! `docs/design-agent-view.md`, section 4.1; `docs/design-m3.md`, section
//! 13.1). Each command reads the store.

use tauri::State;

use super::support::{ready, store_error};
use crate::error::{CommandError, ErrorKind};
use crate::model::{
    AgentHeader, Member, MemberId, MemberKind, MemberView, TranscriptEvent, TranscriptTurn, TurnId,
};
use crate::state::{Core, CoreState};
use crate::store::{StoreError, TurnCursor, TurnPage};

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
) -> Result<Vec<TranscriptTurn>, CommandError> {
    read_transcript_with(
        &*ready(&core, "read_transcript").await?,
        member_id,
        before_turn_id,
        limit,
    )
    .await
}

/// The body of [`read_transcript`]. At most [`TRANSCRIPT_PAGE_LIMIT`] turns.
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn read_transcript_with(
    core: &Core,
    member_id: MemberId,
    before_turn_id: Option<TurnId>,
    limit: Option<u32>,
) -> Result<Vec<TranscriptTurn>, CommandError> {
    const COMMAND: &str = "read_transcript";
    tracing::debug!(command = COMMAND, member = %member_id, "command");
    let limit = limit
        .unwrap_or(TRANSCRIPT_PAGE_LIMIT)
        .clamp(1, TRANSCRIPT_PAGE_LIMIT);
    // #459 (`docs/design-agent-view.md`, section 4.1): the page of
    // `Store::turns_from`, with `session_start`.
    let cursor = before_turn_id.map_or(TurnCursor::Newest, TurnCursor::Before);
    let turns = core
        .store()
        .turns_from(&member_id, &cursor, limit, 0, None)
        .await
        .map_err(|error| store_error(COMMAND, error))?;
    Ok(turns.into_iter().map(transcript_turn).collect())
}

/// The view of one turn page of the store.
fn transcript_turn(page: TurnPage) -> TranscriptTurn {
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
        events: events
            .into_iter()
            .map(|event| TranscriptEvent {
                idx: event.idx,
                kind: event.kind,
                payload: event.payload.to_string(),
            })
            .collect(),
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
) -> Result<TranscriptTurn, CommandError> {
    read_turn_with(
        &*ready(&core, "read_turn").await?,
        member_id,
        turn_id,
        after_idx,
    )
    .await
}

/// The error text of a turn that is not a turn of the member, or that the
/// supervisor did not write yet.
pub const NO_SUCH_TURN: &str = "this turn is not a turn of this agent";

/// The body of [`read_turn`].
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
        .turns_from(&member_id, &TurnCursor::At(turn_id), 1, from_idx, to_idx)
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
