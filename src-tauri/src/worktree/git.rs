//! The git runs of the worktree manager (`docs/design-m2.md`, section 9).
//!
//! Wave 0 (#213): each function is a stub. Issue #216 writes them.

use std::path::Path;

use super::{Git, WorktreeError, WorktreePlan};
use crate::model::{RepoInfo, WorktreeStatus};

/// The error of each git run of wave 0.
fn not_built() -> WorktreeError {
    WorktreeError::Git {
        step: "not implemented",
        message: "the worktree manager is not built yet".to_owned(),
    }
}

pub(super) async fn inspect(git: &Git, path: &Path) -> RepoInfo {
    let _ = (git.env(), git.spawner());
    RepoInfo::not_a_repo(
        path.to_string_lossy().into_owned(),
        Some(not_built().to_string()),
    )
}

pub(super) async fn ensure(
    git: &Git,
    plan: &WorktreePlan,
    first_start: bool,
) -> Result<(), WorktreeError> {
    let _ = (git, plan, first_start);
    Err(not_built())
}

pub(super) async fn status(
    git: &Git,
    plan: &WorktreePlan,
) -> Result<WorktreeStatus, WorktreeError> {
    let _ = (git, plan);
    Err(not_built())
}

pub(super) async fn remove(
    git: &Git,
    plan: &WorktreePlan,
    force: bool,
) -> Result<(), WorktreeError> {
    let _ = (git, plan, force);
    Err(not_built())
}
