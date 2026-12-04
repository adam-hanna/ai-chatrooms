//! Commands about rooms and messages (`docs/design.md`, section 8.2).
//!
//! Stub of wave 0 (#56): each signature is final, and each body returns a
//! `CommandError` of the kind `unavailable`. Issue #69 writes the bodies.

use tauri::State;

use crate::error::CommandError;
use crate::model::{
    MessageDraft, MessageView, NewRoom, PostReceipt, RoomId, RoomSnapshot, RoomSummary, Seq,
};
use crate::state::CoreState;

/// The most messages that `read_messages` returns.
pub const READ_MESSAGES_LIMIT: u32 = 200;

/// Returns each room.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn list_rooms(core: State<'_, CoreState>) -> Result<Vec<RoomSummary>, CommandError> {
    let _ = core;
    Err(CommandError::unavailable(
        "list_rooms is not implemented (issue #69)",
    ))
}

/// Makes a room in the state `running`, with one human member named `human`
/// and the agents. The supervisor starts the agents.
///
/// # Errors
///
/// Returns a [`CommandError`]. The kind is `invalid` when the user can
/// correct the spec.
#[tauri::command]
pub async fn create_room(
    core: State<'_, CoreState>,
    spec: NewRoom,
) -> Result<RoomSnapshot, CommandError> {
    let _ = (core, spec);
    Err(CommandError::unavailable(
        "create_room is not implemented (issue #69)",
    ))
}

/// Returns a room with its members.
///
/// # Errors
///
/// Returns a [`CommandError`] of the kind `not_found` for an unknown room.
#[tauri::command]
pub async fn get_room(
    core: State<'_, CoreState>,
    room_id: RoomId,
) -> Result<RoomSnapshot, CommandError> {
    let _ = (core, room_id);
    Err(CommandError::unavailable(
        "get_room is not implemented (issue #69)",
    ))
}

/// Returns the messages of a room with `seq > after_seq`, in order. With no
/// `after_seq`, the last `limit` messages. At most
/// [`READ_MESSAGES_LIMIT`] messages.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn read_messages(
    core: State<'_, CoreState>,
    room_id: RoomId,
    after_seq: Option<Seq>,
    limit: Option<u32>,
) -> Result<Vec<MessageView>, CommandError> {
    let _ = (core, room_id, after_seq, limit);
    Err(CommandError::unavailable(
        "read_messages is not implemented (issue #69)",
    ))
}

/// Posts a message as the human.
///
/// # Errors
///
/// Returns a [`CommandError`]. The kind is `invalid` when the user can
/// correct the draft.
#[tauri::command]
pub async fn post_message(
    core: State<'_, CoreState>,
    room_id: RoomId,
    draft: MessageDraft,
) -> Result<PostReceipt, CommandError> {
    let _ = (core, room_id, draft);
    Err(CommandError::unavailable(
        "post_message is not implemented (issue #69)",
    ))
}
