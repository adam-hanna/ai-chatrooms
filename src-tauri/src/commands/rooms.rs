//! Commands about rooms and messages (`docs/design.md`, section 8.2).
//!
//! Each command waits for the core and calls a plain function `<name>_with`
//! that takes the [`Core`]. Tests with no Tauri runtime (issue #75) call that
//! function.
//!
//! Stub of wave 0 (#56): the signatures are final, and each body returns a
//! `CommandError` of the kind `unavailable`. Issue #69 writes the bodies.

use tauri::State;

use crate::error::CommandError;
use crate::model::{
    MessageDraft, MessageView, NewRoom, PostReceipt, RoomId, RoomSnapshot, RoomSummary, Seq,
};
use crate::state::{Core, CoreState};

/// The most messages that `read_messages` returns.
pub const READ_MESSAGES_LIMIT: u32 = 200;

fn stub(name: &str) -> CommandError {
    CommandError::unavailable(format!("{name} is not implemented (issue #69)"))
}

/// Returns each room.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn list_rooms(core: State<'_, CoreState>) -> Result<Vec<RoomSummary>, CommandError> {
    list_rooms_with(&*core.ready().await?).await
}

/// The body of [`list_rooms`].
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn list_rooms_with(core: &Core) -> Result<Vec<RoomSummary>, CommandError> {
    let _ = core;
    Err(stub("list_rooms"))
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
    create_room_with(&*core.ready().await?, spec).await
}

/// The body of [`create_room`].
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn create_room_with(core: &Core, spec: NewRoom) -> Result<RoomSnapshot, CommandError> {
    let _ = (core, spec);
    Err(stub("create_room"))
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
    get_room_with(&*core.ready().await?, room_id).await
}

/// The body of [`get_room`].
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn get_room_with(core: &Core, room_id: RoomId) -> Result<RoomSnapshot, CommandError> {
    let _ = (core, room_id);
    Err(stub("get_room"))
}

/// Returns the messages of a room with `seq > after_seq`, in order. With no
/// `after_seq`, the last `limit` messages. At most [`READ_MESSAGES_LIMIT`]
/// messages.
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
    read_messages_with(&*core.ready().await?, room_id, after_seq, limit).await
}

/// The body of [`read_messages`].
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn read_messages_with(
    core: &Core,
    room_id: RoomId,
    after_seq: Option<Seq>,
    limit: Option<u32>,
) -> Result<Vec<MessageView>, CommandError> {
    let _ = (core, room_id, after_seq, limit);
    Err(stub("read_messages"))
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
    post_message_with(&*core.ready().await?, room_id, draft).await
}

/// The body of [`post_message`].
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn post_message_with(
    core: &Core,
    room_id: RoomId,
    draft: MessageDraft,
) -> Result<PostReceipt, CommandError> {
    let _ = (core, room_id, draft);
    Err(stub("post_message"))
}
