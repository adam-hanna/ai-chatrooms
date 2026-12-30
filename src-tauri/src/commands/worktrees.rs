//! Commands about git repositories and the worktrees of agents (PRD 8.7;
//! `docs/design-m2.md`, sections 9 and 11.1).
//!
//! Each command waits for the core and calls a plain function `<name>_with`
//! that takes the [`Core`]. This area may call `worktree` and read the store
//! (`docs/design-m2.md`, section 2). The core stores no worktree state.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use tauri::State;

use super::support::{ready, store_error};
use crate::error::{CommandError, ErrorKind};
use crate::events::DataPart;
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
        .map_err(|error| worktree_error(COMMAND, error))?;
    core.data_changed(DataPart::Worktrees);
    Ok(())
}

/// The error for a repository path that is not a folder that exists.
fn not_a_folder(command: &'static str) -> CommandError {
    tracing::debug!(command, "the repository of a worktree is not a folder");
    CommandError::new(
        ErrorKind::Invalid,
        "the repository path is not a folder that exists; choose the folder of a git \
         repository",
    )
}

/// [`check_worktree_repo`] for the stored repository path of a room
/// (`add_member`). The hub checks that path only at the create of the room,
/// so a stored path that is not absolute on this system is refused here: it
/// is no folder of this system (for example the path `/repo` of a database
/// from another system on Windows). Without this, the agent would take its
/// name and fail at its start.
///
/// # Errors
///
/// As [`check_worktree_repo`], and the kind `invalid` for a path that is
/// not absolute.
pub(super) async fn check_stored_worktree_repo(
    core: &Core,
    command: &'static str,
    repo_path: &str,
) -> Result<(), CommandError> {
    if !Path::new(repo_path).is_absolute() {
        return Err(not_a_folder(command));
    }
    check_worktree_repo(core, command, repo_path).await
}

/// Checks the repository of an agent with a worktree before the hub gets
/// the agent (`docs/design-m2.md`, sections 9 and 10): `repo_path` must be
/// the top-level folder of a git repository. `create_room` and `add_member`
/// call it, so that a bad folder fails at once, not at the start of the
/// agent (`NotARepo`), and so that a refused Add agent does not take the
/// name. A path that is not absolute is left to the hub, which refuses it
/// with its own text at the create of a room. The hub does not check the
/// stored path of a room again: `add_member` uses
/// [`check_stored_worktree_repo`]. A path that is not a folder that exists gets its own
/// text, not "not a git repository". The check runs one git command
/// ([`Git::toplevel`], review of PR #251).
///
/// # Errors
///
/// Returns a [`CommandError`] of the kind `invalid` for a folder that is not
/// the top-level folder of a git repository, and of the kind `internal` when
/// the core has no git runner.
pub(super) async fn check_worktree_repo(
    core: &Core,
    command: &'static str,
    repo_path: &str,
) -> Result<(), CommandError> {
    let path = Path::new(repo_path);
    if !path.is_absolute() {
        return Ok(());
    }
    if !path.is_dir() {
        return Err(not_a_folder(command));
    }
    let toplevel = git_of(core)?.toplevel(path).await;
    match worktree_repo_error(&toplevel, path) {
        None => Ok(()),
        Some(text) => {
            // The text can name the account: the log has no path.
            tracing::debug!(command, "the repository of a worktree is refused");
            Err(CommandError::new(ErrorKind::Invalid, text))
        }
    }
}

/// Why an agent cannot have a worktree in `repo_path`, or `None`, from the
/// top-level folder that git found for it. The rule is the rule of
/// `Git::ensure` (`open_repo`): the real path of the folder is the real path
/// of the top-level folder of its repository. The text of the git error
/// follows, so that git not found (with the install hint) and a time limit
/// are not shown only as "not a git repository".
fn worktree_repo_error(
    toplevel: &Result<PathBuf, WorktreeError>,
    repo_path: &Path,
) -> Option<String> {
    let not_git = |error: Option<String>| {
        let text = "the repository path is not a git repository; choose a git repository, or \
                    turn off the worktree of each agent";
        match error {
            Some(error) if !error.trim().is_empty() => format!("{text} ({})", error.trim()),
            _ => text.to_owned(),
        }
    };
    let toplevel = match toplevel {
        Ok(toplevel) if !toplevel.as_os_str().is_empty() => toplevel,
        Ok(_) => return Some(not_git(None)),
        Err(error) => return Some(not_git(Some(error.to_string()))),
    };
    let real = |path: &Path| {
        crate::process::platform::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
    };
    if real(toplevel) == real(repo_path) {
        return None;
    }
    Some(format!(
        "the repository path is a folder inside a git repository; use the top-level folder \
         {}",
        toplevel.display()
    ))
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
        | WorktreeError::ChangesNotKnown
        | WorktreeError::InUse
        | WorktreeError::ReservedName(_)
        | WorktreeError::UnsafeGitLink { .. } => ErrorKind::Invalid,
        WorktreeError::GitNotFound | WorktreeError::Timeout(_) => ErrorKind::Unavailable,
        WorktreeError::Git { .. } => ErrorKind::Internal,
    };
    let mapped = CommandError::new(kind, error.to_string());
    // A git message can hold a path: the log gets it at debug level only.
    tracing::debug!(command, kind = ?mapped.kind, "the command failed");
    mapped
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(toplevel: &Path) -> Result<PathBuf, WorktreeError> {
        Ok(toplevel.to_path_buf())
    }

    #[test]
    fn a_worktree_needs_the_top_level_folder_of_a_git_repository() {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path();
        let inner = top.join("src");
        std::fs::create_dir(&inner).unwrap();

        // The top-level folder, also by another spelling of the same folder.
        assert_eq!(worktree_repo_error(&found(top), top), None);
        let real_top = crate::process::platform::canonicalize(top).unwrap();
        assert_eq!(worktree_repo_error(&found(&real_top), top), None);

        // A folder inside the repository.
        let error = worktree_repo_error(&found(top), &inner).unwrap();
        assert!(error.contains("top-level folder"), "{error}");

        // Not a repository, also with no top-level folder.
        let not_a_repo = Err(WorktreeError::Git {
            step: "rev-parse",
            message: "fatal: not a git repository".into(),
        });
        for refused in [not_a_repo, found(Path::new(""))] {
            let error = worktree_repo_error(&refused, top).unwrap();
            assert!(error.contains("not a git repository"), "{error}");
        }

        // The text of git follows, for example the install hint.
        let error = worktree_repo_error(&Err(WorktreeError::GitNotFound), top).unwrap();
        assert!(
            error.ends_with(&format!("({})", WorktreeError::GitNotFound)),
            "{error}"
        );
    }
}
