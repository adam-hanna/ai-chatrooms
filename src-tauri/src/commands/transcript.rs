//! The transcript drawer (`docs/design-m3.md`, section 13.1; PRD 11.5). The
//! command reads the store.

use tauri::{Runtime, State, Webview};

use super::agent_window::check_caller;
use super::support::{ready, store_error};
use crate::error::CommandError;
use crate::model::{MemberId, TranscriptEvent, TranscriptTurn, TurnId};
use crate::state::{Core, CoreState};
use crate::store::{TurnCursor, TurnPage};

/// The most turns of one page.
pub const TRANSCRIPT_PAGE_LIMIT: u32 = 50;

/// The last turns of a member before `before_turn_id`, newest last.
///
/// #459 (`docs/design-agent-view.md`, section 3.2): an agent window reads
/// only the transcript of its own member (`check_window`).
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn read_transcript<R: Runtime>(
    webview: Webview<R>,
    core: State<'_, CoreState>,
    member_id: MemberId,
    before_turn_id: Option<TurnId>,
    limit: Option<u32>,
) -> Result<Vec<TranscriptTurn>, CommandError> {
    const COMMAND: &str = "read_transcript";
    let core = ready(&core, COMMAND).await?;
    check_caller(&webview, COMMAND, &member_id)?;
    read_transcript_with(&core, member_id, before_turn_id, limit).await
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
pub(super) fn transcript_turn(page: TurnPage) -> TranscriptTurn {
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
