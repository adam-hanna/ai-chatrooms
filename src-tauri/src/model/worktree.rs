//! The payload types of the worktree commands (`docs/design-m2.md`, sections
//! 3.5 and 9). Types only: the code is in `crate::worktree`.

use serde::{Deserialize, Serialize};

use super::MemberId;

/// The git state of a folder, for the wizard (`inspect_repo`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct RepoInfo {
    /// The folder as the user gave it.
    pub path: String,
    pub is_git: bool,
    /// No folder is at `path`, for example because the user deleted or
    /// renamed it. `false` when the app cannot read the path.
    pub missing: bool,
    /// The root of the repository that holds `path`.
    pub toplevel: Option<String>,
    /// The branch of the main checkout. `None` for a detached HEAD.
    pub branch: Option<String>,
    /// The local branches.
    pub branches: Vec<String>,
    /// The main checkout has uncommitted changes.
    pub dirty: bool,
    /// A text for the user when git failed. `inspect` never fails.
    pub error: Option<String>,
}

impl RepoInfo {
    /// The answer for a folder that is not a git repository, or when git
    /// failed.
    pub fn not_a_repo(path: impl Into<String>, error: Option<String>) -> Self {
        Self {
            path: path.into(),
            is_git: false,
            missing: false,
            toplevel: None,
            branch: None,
            branches: Vec::new(),
            dirty: false,
            error,
        }
    }
}

/// The state of the worktree of one member (`worktree_status`). The core
/// stores none of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct WorktreeStatus {
    pub member_id: MemberId,
    pub path: String,
    pub branch: String,
    pub exists: bool,
    /// The base branch of the room, or `None` for `HEAD`.
    pub base: Option<String>,
    /// The commits of the branch that the base does not have.
    pub ahead: Option<u32>,
    /// `None` when the worktree is not on disk, and also when only files
    /// with a content filter differ: the app runs no filter program, so the
    /// changes are not known (issue #360; `docs/design-m4.md`, 12.1).
    pub dirty: Option<bool>,
    /// Issue #360: the content filters that the configuration of the
    /// repository defines (not the system or global file of the user) and
    /// that a file of the worktree uses. The app runs no such filter, so
    /// these files keep their stored bytes in the worktree. The names come
    /// from the repository: untrusted text.
    pub unconverted_filters: Vec<String>,
}
