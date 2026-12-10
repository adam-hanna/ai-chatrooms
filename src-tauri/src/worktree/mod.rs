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
//! level. The one text that names a tool of one system (how to install git)
//! is in `process/platform.rs`.

use std::ffi::OsStr;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::cli_env::AgentEnv;
use crate::process::ProcessSpawner;
use crate::process::platform::GIT_INSTALL_HINT;

mod git;
mod plan;
#[cfg(test)]
mod tests;

pub use plan::{WorktreePlan, plan, room_slug};

/// The owner name of each git run in the record of child processes.
pub const GIT_OWNER: &str = "worktree";

/// An error of a worktree step. The text is for the user: the member card
/// shows it with the kind `worktree_failed`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WorktreeError {
    #[error("git is not installed; {GIT_INSTALL_HINT}")]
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
    /// The environment of the agents (the login-shell probe), with no
    /// variable of [`REPOSITORY_VARS`]. git is found in its `PATH`, then at
    /// `/usr/bin/git`.
    env: Arc<AgentEnv>,
    /// Each git run is a recorded child of the core.
    spawner: Arc<dyn ProcessSpawner>,
    /// 30 s for `worktree add`, 10 s for each other run.
    limits: git::Limits,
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
    /// The variables of [`REPOSITORY_VARS`] are removed: each run names its
    /// repository with `-C`.
    pub fn new(env: Arc<AgentEnv>, spawner: Arc<dyn ProcessSpawner>) -> Self {
        let env = if env
            .iter()
            .any(|(name, _)| REPOSITORY_VARS.iter().any(|var| OsStr::new(var) == name))
        {
            Arc::new(AgentEnv::from_vars(
                env.iter()
                    .filter(|(name, _)| !REPOSITORY_VARS.iter().any(|var| OsStr::new(var) == *name))
                    .map(|(name, value)| (name.to_owned(), value.to_owned()))
                    .collect(),
            ))
        } else {
            env
        };
        Self {
            env,
            spawner,
            limits: git::Limits::default(),
        }
    }

    /// The same runner with other time limits, for tests.
    #[cfg(test)]
    pub(crate) fn with_limits(
        mut self,
        add: std::time::Duration,
        other: std::time::Duration,
    ) -> Self {
        self.limits = git::Limits { add, other };
        self
    }

    /// The git state of a folder, for the wizard. It never fails: a failure
    /// is in [`crate::model::RepoInfo::error`].
    pub async fn inspect(&self, path: &Path) -> crate::model::RepoInfo {
        git::inspect(self, path).await
    }

    /// The top-level folder of the repository that holds `path`, with one
    /// git run. It is lighter than [`Git::inspect`], for a check of a
    /// repository path (review of PR #251).
    ///
    /// # Errors
    ///
    /// Returns the [`WorktreeError`] of the git run, for example for a folder
    /// that is not in a repository.
    pub async fn toplevel(&self, path: &Path) -> Result<PathBuf, WorktreeError> {
        git::toplevel(self, path).await
    }

    /// Makes sure that the worktree of the plan exists on its branch
    /// (`docs/design-m2.md`, section 9, "ensure"). `first_start`: the member
    /// has no session row.
    ///
    /// Each call holds a lock of the repository for its steps on the
    /// worktree list, from the first `git worktree list` to its end, because
    /// git does not support two `git worktree add` runs on one repository at
    /// the same time (issue #253). These steps run in a task that owns the
    /// lock: when the caller drops the future, the task still ends its git
    /// runs before it releases the lock (issue #248). So two calls of
    /// `ensure` and [`Git::remove`] for one plan never interleave, and the
    /// loser never undoes the worktree of the winner. The lock covers only
    /// the git commands of the app. The supervisor also holds a lock of the
    /// member for each call (review round 2 of PR #233, P2-A).
    ///
    /// Do not drop the future of a first start: the task then ends its
    /// steps, but an app quit can still stop git during the first
    /// `git worktree add`. A later first start deletes the branch that such
    /// an add left when the branch still points at the base commit and no
    /// other worktree uses it; else it gives [`WorktreeError::BranchExists`].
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
    /// worktree. The plan does not know the member: the `member_id` of the
    /// answer is empty, and the caller sets it.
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
}

/// The variables that make git use another repository or index than the one
/// of `-C`. A login shell can set them; a git run never gets them.
const REPOSITORY_VARS: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_NAMESPACE",
    "GIT_PREFIX",
];
