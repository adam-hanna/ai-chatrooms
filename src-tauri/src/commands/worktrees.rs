//! Commands about git repositories and the worktrees of agents (PRD 8.7;
//! `docs/design-m2.md`, sections 9 and 11.1).
//!
//! Each command waits for the core and calls a plain function `<name>_with`
//! that takes the [`Core`]. This area may call `worktree` and read the store
//! (`docs/design-m2.md`, section 2). The core stores no worktree state.

use std::path::Path;
use std::sync::Arc;

use tauri::State;

use super::support::{ready, store_error};
use crate::error::{CommandError, ErrorKind};
use crate::model::{MemberId, RepoInfo, RoomState, WorktreeStatus};
use crate::state::{Core, CoreState};
use crate::store::StoreError;
use crate::worktree::{Git, WorktreeError, WorktreePlan};

/// The text when the core has no git runner (a test core).
const NO_GIT: &str = "the core has no git runner";

/// Returns the git state of a folder, for the New room wizard.
///
/// # Errors
///
/// Returns a [`CommandError`]. A folder that is not a repository is no
/// error: [`RepoInfo::error`] says why.
#[tauri::command]
pub async fn inspect_repo(
    core: State<'_, CoreState>,
    path: String,
) -> Result<RepoInfo, CommandError> {
    inspect_repo_with(&*ready(&core, "inspect_repo").await?, path).await
}

/// The body of [`inspect_repo`].
///
/// # Errors
///
/// Returns a [`CommandError`] of the kind `internal` when the core has no
/// git runner.
pub async fn inspect_repo_with(core: &Core, path: String) -> Result<RepoInfo, CommandError> {
    const COMMAND: &str = "inspect_repo";
    // The path can name the account: log only that the command ran.
    tracing::debug!(command = COMMAND, "command");
    Ok(git_of(core)?.inspect(Path::new(&path)).await)
}

/// Returns the branch, the commits ahead and the dirty flag of the worktree
/// of a member.
///
/// # Errors
///
/// Returns a [`CommandError`]. The kind is `invalid` when the member has no
/// worktree.
#[tauri::command]
pub async fn worktree_status(
    core: State<'_, CoreState>,
    member_id: MemberId,
) -> Result<WorktreeStatus, CommandError> {
    worktree_status_with(&*ready(&core, "worktree_status").await?, member_id).await
}

/// The body of [`worktree_status`].
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn worktree_status_with(
    core: &Core,
    member_id: MemberId,
) -> Result<WorktreeStatus, CommandError> {
    const COMMAND: &str = "worktree_status";
    tracing::debug!(command = COMMAND, member = %member_id, "command");
    let (plan, _) = plan_of(core, COMMAND, &member_id).await?;
    let mut status = git_of(core)?
        .status(&plan)
        .await
        .map_err(|error| worktree_error(COMMAND, error))?;
    // The plan does not know the member.
    status.member_id = member_id;
    Ok(status)
}

/// Removes the worktree of a removed member or of a member of a closed room.
/// The branch stays. A dirty worktree needs `force: true`.
///
/// # Errors
///
/// Returns a [`CommandError`]. The kind is `invalid` when the worktree is in
/// use, or dirty with no `force`.
#[tauri::command]
pub async fn delete_worktree(
    core: State<'_, CoreState>,
    member_id: MemberId,
    force: bool,
) -> Result<(), CommandError> {
    delete_worktree_with(&*ready(&core, "delete_worktree").await?, member_id, force).await
}

/// The body of [`delete_worktree`].
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn delete_worktree_with(
    core: &Core,
    member_id: MemberId,
    force: bool,
) -> Result<(), CommandError> {
    const COMMAND: &str = "delete_worktree";
    tracing::debug!(command = COMMAND, member = %member_id, force, "command");
    let (plan, in_use) = plan_of(core, COMMAND, &member_id).await?;
    if in_use {
        return Err(worktree_error(COMMAND, WorktreeError::InUse));
    }
    git_of(core)?
        .remove(&plan, force)
        .await
        .map_err(|error| worktree_error(COMMAND, error))
}

/// The git runner of the core.
fn git_of(core: &Core) -> Result<&Arc<Git>, CommandError> {
    core.git()
        .ok_or_else(|| CommandError::new(ErrorKind::Internal, NO_GIT))
}

/// The worktree plan of a member, and `true` when the worktree is in use:
/// the member is active in a room that is not closed.
async fn plan_of(
    core: &Core,
    command: &'static str,
    member_id: &MemberId,
) -> Result<(WorktreePlan, bool), CommandError> {
    let store = core.store();
    let not_found = || StoreError::NotFound(format!("member {member_id}"));
    let member = store
        .member(member_id)
        .await
        .map_err(|error| store_error(command, error))?
        .ok_or_else(|| store_error(command, not_found()))?;
    let room = store
        .room(&member.room_id)
        .await
        .map_err(|error| store_error(command, error))?
        .ok_or_else(|| store_error(command, not_found()))?;
    let plan = WorktreePlan::of_member(&room, &member).ok_or_else(|| {
        CommandError::new(
            ErrorKind::Invalid,
            format!("the agent \"{}\" has no worktree", member.name),
        )
    })?;
    let in_use = member.removed_at.is_none() && room.state != RoomState::Closed;
    Ok((plan, in_use))
}

/// Maps an error of a worktree step. The text is for the user.
fn worktree_error(command: &'static str, error: WorktreeError) -> CommandError {
    let kind = match &error {
        WorktreeError::NotARepo(_)
        | WorktreeError::BranchExists(_)
        | WorktreeError::PathTaken(_)
        | WorktreeError::Dirty
        | WorktreeError::InUse => ErrorKind::Invalid,
        WorktreeError::GitNotFound | WorktreeError::Timeout(_) => ErrorKind::Unavailable,
        WorktreeError::Git { .. } => ErrorKind::Internal,
    };
    let mapped = CommandError::new(kind, error.to_string());
    // A git message can hold a path: the log gets it at debug level only.
    tracing::debug!(command, kind = ?mapped.kind, "the command failed");
    mapped
}
