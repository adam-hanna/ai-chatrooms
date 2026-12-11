//! The transcript drawer (`docs/design-m3.md`, section 13.1; PRD 11.5). The
//! command reads the store.

use tauri::State;

use super::support::{ready, store_error};
use crate::error::CommandError;
use crate::model::{MemberId, TranscriptEvent, TranscriptTurn, TurnId};
use crate::state::{Core, CoreState};

/// The most turns of one page.
pub const TRANSCRIPT_PAGE_LIMIT: u32 = 50;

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
    let core = ready(&core, "read_transcript").await?;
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
    let turns = core
        .store()
        .transcript(&member_id, before_turn_id.as_ref(), limit)
        .await
        .map_err(|error| store_error(COMMAND, error))?;
    Ok(turns
        .into_iter()
        .map(|(turn, events)| TranscriptTurn {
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
        })
        .collect())
}
