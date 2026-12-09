//! The worktree manager: it creates, inspects and removes the git worktrees
//! of agents (PRD 8.7; `docs/design-m2.md`, section 9).
//!
//! - `mod.rs`: the API, [`Git`] and its errors.
//! - `git.rs`: the git runs. Each run is a recorded child of the spawner
//!   (owner `worktree`), with `-C <repo>`, the agent environment,
//!   `GIT_TERMINAL_PROMPT=0` and a time limit.
//! - `plan.rs`: the names of a worktree. It is pure and runs no git, so the
//!   hub may import it.
//!
//! The module builds paths with `std::path` only. It knows nothing about the
//! hub, the drivers or a provider. No git output goes to a log above debug
//! level.
//!
//! Wave 0 (#213) gives the signatures. Each git run returns
//! [`WorktreeError::Git`] with the step `not implemented`, and
//! [`room_slug`] returns `room`. Issue #216 writes them.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::cli_env::AgentEnv;
use crate::process::ProcessSpawner;

mod git;
mod plan;

pub use plan::{WorktreePlan, plan, room_slug};

/// The owner name of each git run in the record of child processes.
pub const GIT_OWNER: &str = "worktree";

/// An error of a worktree step. The text is for the user: the member card
/// shows it with the kind `worktree_failed`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WorktreeError {
    #[error("git is not installed; install it with: xcode-select --install")]
    GitNotFound,
    #[error("{} is not a git repository", .0.display())]
    NotARepo(PathBuf),
    #[error("the branch {0} exists; delete it or rename the room")]
    BranchExists(String),
    #[error("{} exists and is not the worktree of this agent", .0.display())]
    PathTaken(PathBuf),
    #[error("the worktree has uncommitted changes")]
    Dirty,
    #[error("the worktree is in use: remove the agent or close the room first")]
    InUse,
    #[error("git failed at {step}: {message}")]
    Git { step: &'static str, message: String },
    #[error("git did not end in time at {0}")]
    Timeout(&'static str),
}

/// Runs git for the worktrees of the agents. One value serves the whole
/// core: the supervisor (`ensure` at each start) and the worktree commands.
#[derive(Clone)]
pub struct Git {
    /// The environment of the agents (the login-shell probe). git is found
    /// in its `PATH`, then at `/usr/bin/git`.
    env: Arc<AgentEnv>,
    /// Each git run is a recorded child of the core.
    spawner: Arc<dyn ProcessSpawner>,
}

impl fmt::Debug for Git {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The environment is never printed (AGENTS.md).
        f.debug_struct("Git").finish_non_exhaustive()
    }
}

impl Git {
    /// A git runner with the environment of the agents and the spawner of
    /// the core.
    pub fn new(env: Arc<AgentEnv>, spawner: Arc<dyn ProcessSpawner>) -> Self {
        Self { env, spawner }
    }

    /// The git state of a folder, for the wizard. It never fails: a failure
    /// is in [`crate::model::RepoInfo::error`].
    pub async fn inspect(&self, path: &Path) -> crate::model::RepoInfo {
        git::inspect(self, path).await
    }

    /// Makes sure that the worktree of the plan exists on its branch
    /// (`docs/design-m2.md`, section 9, "ensure"). `first_start`: the member
    /// has no session row.
    ///
    /// # Errors
    ///
    /// Returns a [`WorktreeError`].
    pub async fn ensure(
        &self,
        plan: &WorktreePlan,
        first_start: bool,
    ) -> Result<(), WorktreeError> {
        git::ensure(self, plan, first_start).await
    }

    /// The branch, the commits ahead of the base and the dirty flag of a
    /// worktree.
    ///
    /// # Errors
    ///
    /// Returns a [`WorktreeError`].
    pub async fn status(
        &self,
        plan: &WorktreePlan,
    ) -> Result<crate::model::WorktreeStatus, WorktreeError> {
        git::status(self, plan).await
    }

    /// Removes a worktree. Its branch stays, so no commit is lost. A dirty
    /// worktree needs `force: true`.
    ///
    /// # Errors
    ///
    /// Returns [`WorktreeError::Dirty`] for a dirty worktree with no
    /// `force`, or another [`WorktreeError`].
    pub async fn remove(&self, plan: &WorktreePlan, force: bool) -> Result<(), WorktreeError> {
        git::remove(self, plan, force).await
    }

    /// The environment of the git runs.
    pub(crate) fn env(&self) -> &AgentEnv {
        &self.env
    }

    /// The spawner of the git runs.
    pub(crate) fn spawner(&self) -> &dyn ProcessSpawner {
        self.spawner.as_ref()
    }
}
