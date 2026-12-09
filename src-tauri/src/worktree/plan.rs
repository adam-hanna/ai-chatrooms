//! The names of a worktree (`docs/design-m2.md`, section 9, "Names"). Pure:
//! it runs no git, so the hub may import it.
//!
//! Path: `<repo>/.aichatrooms/worktrees/<slug>/<member>`. Branch:
//! `aichatrooms/<slug>/<member>`. Wave 0 (#213): [`room_slug`] returns
//! `room`. Issue #216 writes the slug rule.

use std::path::PathBuf;

use crate::model::{Member, Room, RoomId};

/// The folder of the app in a repository. The first worktree of a
/// repository adds `/.aichatrooms/` to `<git dir>/info/exclude`.
pub const APP_DIR: &str = ".aichatrooms";

/// The prefix of each worktree branch.
pub const BRANCH_PREFIX: &str = "aichatrooms";

/// The worktree of one member.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreePlan {
    /// The repository of the room.
    pub repo: PathBuf,
    /// The folder of the worktree.
    pub path: PathBuf,
    pub branch: String,
    /// `rooms.base_branch`. `None`: `HEAD`.
    pub base: Option<String>,
}

impl WorktreePlan {
    /// The plan of a member that exists, from the names that the hub wrote
    /// at its creation. `None` when the worktree of the member is off, or
    /// the room has no repository.
    pub fn of_member(room: &Room, member: &Member) -> Option<Self> {
        Some(Self {
            repo: PathBuf::from(room.repo_path.as_ref()?),
            path: PathBuf::from(member.worktree_path.as_ref()?),
            branch: member.branch.clone()?,
            base: room.base_branch.clone(),
        })
    }
}

/// The slug of a room: the room name in lowercase ASCII letters, digits and
/// hyphens (at most 32 characters, `room` when empty), then `-` and the last
/// 6 hex characters of the room ID.
pub fn room_slug(room_name: &str, room_id: &RoomId) -> String {
    let _ = (room_name, room_id);
    "room".to_owned()
}

/// The worktree of a member. A member name already matches
/// `[a-z0-9-]{1,24}`.
pub fn plan(
    repo: &str,
    room_name: &str,
    room_id: &RoomId,
    member: &str,
    base: Option<&str>,
) -> WorktreePlan {
    let slug = room_slug(room_name, room_id);
    let repo = PathBuf::from(repo);
    let path = repo
        .join(APP_DIR)
        .join("worktrees")
        .join(&slug)
        .join(member);
    WorktreePlan {
        repo,
        path,
        branch: format!("{BRANCH_PREFIX}/{slug}/{member}"),
        base: base.map(str::to_owned),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plan_puts_the_worktree_in_the_folder_of_the_app() {
        let plan = plan(
            "/work/repo",
            "Billing",
            &RoomId::from("r"),
            "impl",
            Some("main"),
        );
        let slug = room_slug("Billing", &RoomId::from("r"));
        assert_eq!(
            plan.path,
            PathBuf::from("/work/repo/.aichatrooms/worktrees")
                .join(&slug)
                .join("impl")
        );
        assert_eq!(plan.branch, format!("aichatrooms/{slug}/impl"));
        assert_eq!(plan.base.as_deref(), Some("main"));
    }
}
