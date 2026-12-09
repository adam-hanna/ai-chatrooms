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
    pub dirty: Option<bool>,
}
