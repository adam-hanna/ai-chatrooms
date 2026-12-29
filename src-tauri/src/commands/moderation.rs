//! Commands of the human about routing and closing (PRD 7.3, 11.2;
//! `docs/design-m2.md`, section 11.1).
//!
//! Each command waits for the core and calls a plain function `<name>_with`
//! that takes the [`Core`]. Each body makes one call to the hub or to a
//! store read. The hub decides each rule.

use tauri::State;

use super::support::{hub_error, ready, store_error};
use crate::error::{CommandError, ErrorKind};
use crate::hub::PostOrigin;
use crate::model::{DecisionDraft, PostReceipt, RoomEventView, RoomId, RoomSummary, Seq};
use crate::state::{Core, CoreState};

/// The most room events that `read_room_events` returns. `ROOM_EVENTS_LIMIT`
/// in `src/state/controller.ts` and `EVENT_PAGE` in
/// `src/features/agentView/controller.ts` must have the same value: the UI
/// takes a shorter page as the first page of the room (`docs/design-m2.md`,
/// 11.3). A test of `controller.test.ts` of the agent view checks it.
pub const READ_ROOM_EVENTS_LIMIT: u32 = 200;

/// Routes or dismisses a message that needs routing, as the human.
///
/// # Errors
///
/// Returns a [`CommandError`]. The kind is `invalid` when the message needs
/// no routing or the decision is not valid.
#[tauri::command]
pub async fn decide_message(
    core: State<'_, CoreState>,
    room_id: RoomId,
    seq: Seq,
    decision: DecisionDraft,
) -> Result<PostReceipt, CommandError> {
    decide_message_with(
        &*ready(&core, "decide_message").await?,
        room_id,
        seq,
        decision,
    )
    .await
}

/// The body of [`decide_message`]. The decider is always the human of the
/// room.
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn decide_message_with(
    core: &Core,
    room_id: RoomId,
    seq: Seq,
    decision: DecisionDraft,
) -> Result<PostReceipt, CommandError> {
    const COMMAND: &str = "decide_message";
    // A note or a reason is text of the user: do not log it.
    tracing::debug!(command = COMMAND, room = %room_id, seq, "command");
    let origin = PostOrigin::Human {
        room: room_id.clone(),
    };
    core.hub()
        .decide(origin, room_id, seq, decision)
        .await
        .map_err(|error| hub_error(COMMAND, error))
}

/// Delivers a message that the depth cap held, at depth 0 (Continue).
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn continue_message(
    core: State<'_, CoreState>,
    room_id: RoomId,
    seq: Seq,
) -> Result<PostReceipt, CommandError> {
    continue_message_with(&*ready(&core, "continue_message").await?, room_id, seq).await
}

/// The body of [`continue_message`].
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn continue_message_with(
    core: &Core,
    room_id: RoomId,
    seq: Seq,
) -> Result<PostReceipt, CommandError> {
    const COMMAND: &str = "continue_message";
    tracing::debug!(command = COMMAND, room = %room_id, seq, "command");
    core.hub()
        .continue_message(room_id, seq)
        .await
        .map_err(|error| hub_error(COMMAND, error))
}

/// Accepts or declines the close proposal of the moderator.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn answer_close(
    core: State<'_, CoreState>,
    room_id: RoomId,
    accept: bool,
) -> Result<RoomSummary, CommandError> {
    answer_close_with(&*ready(&core, "answer_close").await?, room_id, accept).await
}

/// The body of [`answer_close`].
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn answer_close_with(
    core: &Core,
    room_id: RoomId,
    accept: bool,
) -> Result<RoomSummary, CommandError> {
    const COMMAND: &str = "answer_close";
    tracing::debug!(command = COMMAND, room = %room_id, accept, "command");
    core.hub()
        .answer_close(room_id, accept)
        .await
        .map_err(|error| hub_error(COMMAND, error))
}

/// Returns the room events with `id > afterId`, in order. With `beforeId`,
/// the last `limit` events with `id < beforeId` (the page before the oldest
/// event that the UI has). With neither, the last `limit` events. At most
/// [`READ_ROOM_EVENTS_LIMIT`] events. `afterId` and `beforeId` together are
/// `invalid`.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn read_room_events(
    core: State<'_, CoreState>,
    room_id: RoomId,
    after_id: Option<i64>,
    before_id: Option<i64>,
    limit: Option<u32>,
) -> Result<Vec<RoomEventView>, CommandError> {
    read_room_events_with(
        &*ready(&core, "read_room_events").await?,
        room_id,
        after_id,
        before_id,
        limit,
    )
    .await
}

/// The body of [`read_room_events`]. `limit: None` and a limit above
/// [`READ_ROOM_EVENTS_LIMIT`] give [`READ_ROOM_EVENTS_LIMIT`].
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn read_room_events_with(
    core: &Core,
    room_id: RoomId,
    after_id: Option<i64>,
    before_id: Option<i64>,
    limit: Option<u32>,
) -> Result<Vec<RoomEventView>, CommandError> {
    const COMMAND: &str = "read_room_events";
    let limit = limit.map_or(READ_ROOM_EVENTS_LIMIT, |limit| {
        limit.min(READ_ROOM_EVENTS_LIMIT)
    });
    tracing::debug!(command = COMMAND, room = %room_id, ?after_id, ?before_id, limit, "command");
    let store = core.store();
    let events = match (after_id, before_id) {
        (Some(_), Some(_)) => {
            return Err(CommandError::new(
                ErrorKind::Invalid,
                "give afterId or beforeId, not both",
            ));
        }
        (None, Some(before)) => store.room_events_before(&room_id, before, limit).await,
        (after, None) => store.room_events(&room_id, after, limit).await,
    }
    .map_err(|error| store_error(COMMAND, error))?;
    Ok(events.iter().map(RoomEventView::from_event).collect())
}
