//! Commands about the lifecycle of a room and its members (PRD F2, F7;
//! `docs/design-m2.md`, section 11.1). `create_room` is in `rooms.rs`.
//!
//! Each command waits for the core and calls a plain function `<name>_with`
//! that takes the [`Core`]. Each body makes one call to the hub, which
//! decides each rule.

use tauri::State;

use super::support::{hub_error, ready, store_error};
use super::worktrees::check_worktree_repo;
use crate::error::CommandError;
use crate::model::{
    MemberId, MemberView, NewMember, RoomAction, RoomId, RoomPatch, RoomSummary, Seq,
};
use crate::state::{Core, CoreState};

/// Changes the brief or the guardrail settings of a room.
///
/// # Errors
///
/// Returns a [`CommandError`]. The kind is `invalid` when the user can
/// correct the patch.
#[tauri::command]
pub async fn update_room(
    core: State<'_, CoreState>,
    room_id: RoomId,
    patch: RoomPatch,
) -> Result<RoomSummary, CommandError> {
    update_room_with(&*ready(&core, "update_room").await?, room_id, patch).await
}

/// The body of [`update_room`].
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn update_room_with(
    core: &Core,
    room_id: RoomId,
    patch: RoomPatch,
) -> Result<RoomSummary, CommandError> {
    const COMMAND: &str = "update_room";
    // The brief can be long: log only what changes.
    tracing::debug!(
        command = COMMAND,
        room = %room_id,
        brief = patch.brief.is_some(),
        settings = patch.settings.is_some(),
        "command"
    );
    core.hub()
        .update_room(room_id, patch)
        .await
        .map_err(|error| hub_error(COMMAND, error))
}

/// Pauses, resumes, closes or reopens a room.
///
/// # Errors
///
/// Returns a [`CommandError`]. The kind is `invalid` for an action that the
/// state of the room does not permit.
#[tauri::command]
pub async fn set_room_state(
    core: State<'_, CoreState>,
    room_id: RoomId,
    action: RoomAction,
) -> Result<RoomSummary, CommandError> {
    set_room_state_with(&*ready(&core, "set_room_state").await?, room_id, action).await
}

/// The body of [`set_room_state`].
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn set_room_state_with(
    core: &Core,
    room_id: RoomId,
    action: RoomAction,
) -> Result<RoomSummary, CommandError> {
    const COMMAND: &str = "set_room_state";
    tracing::debug!(command = COMMAND, room = %room_id, %action, "command");
    core.hub()
        .set_room_state(room_id, action)
        .await
        .map_err(|error| hub_error(COMMAND, error))
}

/// Adds an agent to a room that is not closed.
///
/// # Errors
///
/// Returns a [`CommandError`]. The kind is `invalid` when the user can
/// correct the agent.
#[tauri::command]
pub async fn add_member(
    core: State<'_, CoreState>,
    room_id: RoomId,
    member: NewMember,
) -> Result<MemberView, CommandError> {
    add_member_with(&*ready(&core, "add_member").await?, room_id, member).await
}

/// The body of [`add_member`]. For an agent with a worktree, the command
/// first checks that the repository path of the room is the top-level
/// folder of a git repository (`docs/design-m2.md`, section 10). A refused
/// agent thus does not take its name: a name stays taken after a remove.
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn add_member_with(
    core: &Core,
    room_id: RoomId,
    member: NewMember,
) -> Result<MemberView, CommandError> {
    const COMMAND: &str = "add_member";
    tracing::debug!(command = COMMAND, room = %room_id, name = %member.agent.name, "command");
    if member.agent.worktree {
        // An unknown room, or a room with no repository path: the hub
        // gives the error.
        let room = core
            .store()
            .room(&room_id)
            .await
            .map_err(|error| store_error(COMMAND, error))?;
        if let Some(repo_path) = room.and_then(|room| room.repo_path) {
            check_worktree_repo(core, COMMAND, &repo_path).await?;
        }
    }
    core.hub()
        .add_member(room_id, member)
        .await
        .map_err(|error| hub_error(COMMAND, error))
}

/// Removes an agent from its room. Its messages and its worktree stay.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn remove_member(
    core: State<'_, CoreState>,
    member_id: MemberId,
) -> Result<(), CommandError> {
    remove_member_with(&*ready(&core, "remove_member").await?, member_id).await
}

/// The body of [`remove_member`].
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn remove_member_with(core: &Core, member_id: MemberId) -> Result<(), CommandError> {
    const COMMAND: &str = "remove_member";
    tracing::debug!(command = COMMAND, member = %member_id, "command");
    core.hub()
        .remove_member(member_id)
        .await
        .map_err(|error| hub_error(COMMAND, error))
}

/// Moves the read `seq` of the human forward. It never moves back.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn mark_room_read(
    core: State<'_, CoreState>,
    room_id: RoomId,
    seq: Seq,
) -> Result<(), CommandError> {
    mark_room_read_with(&*ready(&core, "mark_room_read").await?, room_id, seq).await
}

/// The body of [`mark_room_read`].
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn mark_room_read_with(
    core: &Core,
    room_id: RoomId,
    seq: Seq,
) -> Result<(), CommandError> {
    const COMMAND: &str = "mark_room_read";
    tracing::debug!(command = COMMAND, room = %room_id, seq, "command");
    core.hub()
        .mark_read(room_id, seq)
        .await
        .map_err(|error| hub_error(COMMAND, error))
}
