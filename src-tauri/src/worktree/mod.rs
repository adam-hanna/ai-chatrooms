//! The worktree manager: it creates, inspects and removes the git worktrees
//! of agents (PRD 8.7; `docs/design-m2.md`, section 9).
//!
//! - `mod.rs`: the API, [`Git`] and its errors.
//! - `git.rs`: the git runs. Each run is a recorded child of the spawner
//!   (owner `worktree`), with `-C <repo>`, the agent environment with no
//!   inherited git variable, the fixed overrides of `git.rs` and a time
//!   limit. The git calls of the app do not trust repository configuration
//!   (issue #360): the module documentation of `git.rs` has the table.
//! - `plan.rs`: the names of a worktree. It is pure and runs no git, so the
//!   hub may import it.
//! - `trust.rs`: the root rule and the file scan of the trust of a
//!   repository (issue #370). It runs no git and follows no symbolic link.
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
use crate::process::platform::{self, GIT_INSTALL_HINT};

mod git;
mod plan;
#[cfg(test)]
mod tests;
pub mod trust;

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
    /// Issue #360: the app cannot tell whether the worktree has uncommitted
    /// changes: only files with a content filter differ, or a folder holds
    /// a nested repository. A delete needs `force`.
    #[error(
        "the app cannot tell whether the worktree has uncommitted changes (files with a content filter, or a nested repository); delete it with its changes"
    )]
    ChangesNotKnown,
    #[error("the worktree is in use: remove the agent or close the room first")]
    InUse,
    #[error("git failed at {step}: {message}")]
    Git { step: &'static str, message: String },
    #[error("git did not end in time at {0}")]
    Timeout(&'static str),
    /// The name of the agent is the name of a device of this system
    /// (Windows: `con`, `nul`, `com1`, ..). No folder and no branch file
    /// can have it.
    #[error(
        "this system keeps the name \"{0}\" for a device, so no worktree folder can have it; give the agent another name"
    )]
    ReservedName(String),
    /// Issue #360: the `.git` entry of the worktree is not the link file
    /// that git made for it. The app runs no git command in that worktree.
    #[error("{} has {reason}; the app runs no git command in this worktree", .path.display())]
    UnsafeGitLink { path: PathBuf, reason: &'static str },
}

/// Runs git for the worktrees of the agents. One value serves the whole
/// core: the supervisor (`ensure` at each start) and the worktree commands.
#[derive(Clone)]
pub struct Git {
    /// The environment of the agents (the login-shell probe) after
    /// [`git_env`]. git is found in its `PATH`, then at `/usr/bin/git`.
    env: Arc<AgentEnv>,
    /// Each git run is a recorded child of the core.
    spawner: Arc<dyn ProcessSpawner>,
    /// 30 s for `worktree add`, 10 s for each other run.
    limits: git::Limits,
    /// The private folder of the hooks folders of the runs (issue #451;
    /// `platform::no_hooks_dir`, only used on Windows). The core sets the
    /// folder [`platform::HOOKS_DIRS`] of its data directory
    /// ([`Git::with_hooks_dirs`]). Else (tests) a folder of that name in the
    /// temporary folder of the system.
    hooks_dirs: PathBuf,
}

impl fmt::Debug for Git {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The environment is never printed (AGENTS.md).
        f.debug_struct("Git").finish_non_exhaustive()
    }
}

impl Git {
    /// A git runner with the environment of the agents and the spawner of
    /// the core. The environment goes through [`git_env`].
    pub fn new(env: Arc<AgentEnv>, spawner: Arc<dyn ProcessSpawner>) -> Self {
        Self {
            env: Arc::new(git_env(&env)),
            spawner,
            limits: git::Limits::default(),
            hooks_dirs: std::env::temp_dir().join(format!("aichatrooms-{}", platform::HOOKS_DIRS)),
        }
    }

    /// The same runner with the hooks folders of its git runs in
    /// `hooks_dirs` (issue #451). The core gives the folder
    /// [`platform::HOOKS_DIRS`] of its data directory.
    pub fn with_hooks_dirs(mut self, hooks_dirs: PathBuf) -> Self {
        self.hooks_dirs = hooks_dirs;
        self
    }

    /// Removes the hooks folders that the git runs of an earlier core left
    /// (a crash or a kill; issue #451). Call it once at startup, before the
    /// first git run.
    pub fn sweep_hooks_dirs(&self) {
        platform::sweep_hooks_dirs(&self.hooks_dirs);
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

/// The variables of the form `GIT_*` that a git run keeps from the agent
/// environment (issue #360). Each one names a configuration file that the
/// user chose, or makes the search for a repository stop earlier. The fixed
/// overrides of `git.rs` win over each configuration file. Each other
/// `GIT_*` variable is removed: for example `GIT_DIR` and `GIT_WORK_TREE`
/// (another repository), `GIT_CONFIG_PARAMETERS` and `GIT_CONFIG_COUNT`
/// (configuration), `GIT_EXEC_PATH` (other git programs), `GIT_SSH_COMMAND`,
/// `GIT_ASKPASS`, `GIT_EXTERNAL_DIFF`, `GIT_EDITOR`, `GIT_PAGER` (programs)
/// and `GIT_TRACE*` (files).
pub(crate) const KEPT_GIT_VARS: &[&str] = &[
    "GIT_CEILING_DIRECTORIES",
    "GIT_CONFIG_GLOBAL",
    "GIT_CONFIG_NOSYSTEM",
    "GIT_CONFIG_SYSTEM",
];

/// The environment of each git run: the agent environment with no `GIT_*`
/// variable other than [`KEPT_GIT_VARS`], and a `PATH` with only its
/// absolute folders. git runs its helpers (a filter of the user, `sh`) by a
/// search of `PATH` in the folder of the repository, so a relative folder
/// (`.`, or an empty entry) would find a program that an agent wrote there.
fn git_env(env: &AgentEnv) -> AgentEnv {
    let vars = env
        .iter()
        .filter(|(name, _)| {
            let bytes = name.as_encoded_bytes();
            !bytes.starts_with(b"GIT_")
                || KEPT_GIT_VARS.iter().any(|kept| OsStr::new(kept) == *name)
        })
        .map(|(name, value)| {
            if name == "PATH" {
                let absolute: Vec<PathBuf> = std::env::split_paths(value)
                    .filter(|dir| dir.is_absolute())
                    .collect();
                let path = std::env::join_paths(absolute).unwrap_or_default();
                (name.to_owned(), path)
            } else {
                (name.to_owned(), value.to_owned())
            }
        })
        .collect();
    AgentEnv::from_vars(vars)
}
