//! Commands about the lifecycle of a room and its members (PRD F2, F7;
//! `docs/design-m2.md`, section 11.1). `create_room` is in `rooms.rs`.
//!
//! Each command waits for the core and calls a plain function `<name>_with`
//! that takes the [`Core`]. Each body makes one call to the hub, which
//! decides each rule.

use std::path::Path;

use tauri::State;

use super::support::{hub_error, ready, store_error, supervisor_error};
use super::worktrees::check_stored_worktree_repo;
use crate::error::{CommandError, ErrorKind};
use crate::model::{
    AdoptSession, MemberId, MemberView, NewMember, ProviderId, RoomAction, RoomId, RoomPatch,
    RoomSummary, Seq,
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

/// Issue #500 (`docs/design-m3.md`, section 19.3): turns the room switch
/// "Full auto for every agent" on or off. This command changes only the
/// switch, so its arguments show by themselves when the switch goes on
/// (`docs/design-phone.md`, section 16.3). No bus tool calls it.
///
/// # Errors
///
/// Returns a [`CommandError`]. The kind is `conflict` when the stored switch
/// is not `expected`, the value that the form loaded.
#[tauri::command]
pub async fn set_room_full_auto(
    core: State<'_, CoreState>,
    room_id: RoomId,
    on: bool,
    expected: bool,
) -> Result<RoomSummary, CommandError> {
    set_room_full_auto_with(
        &*ready(&core, "set_room_full_auto").await?,
        room_id,
        on,
        expected,
    )
    .await
}

/// The body of [`set_room_full_auto`].
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn set_room_full_auto_with(
    core: &Core,
    room_id: RoomId,
    on: bool,
    expected: bool,
) -> Result<RoomSummary, CommandError> {
    const COMMAND: &str = "set_room_full_auto";
    tracing::debug!(command = COMMAND, room = %room_id, on, expected, "command");
    core.hub()
        .set_room_full_auto(room_id, on, expected)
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
/// folder of a git repository (`docs/design-m2.md`, section 10). For an
/// adopted session, it first checks the folder of the session with the CLI
/// (`docs/design-m3.md`, section 9.2). A refused agent thus does not take
/// its name: a name stays taken after a remove.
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
    if let Some(adopt) = &member.adopt {
        check_adopted_folder(core, COMMAND, &member.agent.provider, adopt).await?;
    }
    if member.agent.worktree {
        // An unknown room, or a room with no repository path: the hub
        // gives the error.
        let room = core
            .store()
            .room(&room_id)
            .await
            .map_err(|error| store_error(COMMAND, error))?;
        if let Some(repo_path) = room.and_then(|room| room.repo_path) {
            check_stored_worktree_repo(core, COMMAND, &repo_path).await?;
        }
    }
    core.hub()
        .add_member(room_id, member)
        .await
        .map_err(|error| hub_error(COMMAND, error))
}

/// The checks of an adopted session before the hub (`docs/design-m3.md`,
/// section 9.2): the supervisor describes the session with its CLI, and the
/// working directory that the user confirmed must be the one of the CLI and
/// must be a folder that exists. The hub then writes `adopt.cwd`, so the
/// member runs in the folder of the CLI. The hub makes the other checks
/// (`terminalClosed`, no worktree, no other owner of the session).
///
/// # Errors
///
/// `invalid` for another folder or a folder that does not exist. The errors
/// of the supervisor (for example an unknown session) keep their kind.
async fn check_adopted_folder(
    core: &Core,
    command: &'static str,
    provider: &ProviderId,
    adopt: &AdoptSession,
) -> Result<(), CommandError> {
    let session = core
        .supervisors()
        .describe_session(provider.clone(), adopt.session_id.clone())
        .await
        .map_err(|error| supervisor_error(command, error))?;
    if session.cwd != adopt.cwd {
        // No path in the log: it can hold the name of the user.
        tracing::debug!(
            command,
            "the folder of an adopted session differs from the CLI"
        );
        return Err(CommandError::new(
            ErrorKind::Invalid,
            "the session works in another folder now; select the session again",
        ));
    }
    if !Path::new(&session.cwd).is_dir() {
        tracing::debug!(command, "the folder of an adopted session does not exist");
        return Err(CommandError::new(
            ErrorKind::Invalid,
            "the folder of the session does not exist; select another session",
        ));
    }
    Ok(())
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
