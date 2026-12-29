//! The names of a worktree (`docs/design-m2.md`, section 9, "Names"). Pure:
//! it runs no git, so the hub may import it.
//!
//! Path: `<repo>/.aichatrooms/worktrees/<slug>/<member>`. Branch:
//! `aichatrooms/<slug>/<member>`. The slug ends with `-` and 6 hex
//! characters of the room ID (decisions 2 and 3, section 15).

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

/// The maximum length of the name part of a slug.
const MAX_NAME_PART: usize = 32;

/// The count of hex characters of the room ID at the end of a slug.
const ID_PART: usize = 6;

/// The slug of a room: the room name in lowercase ASCII letters, digits and
/// hyphens (at most 32 characters, `room` when empty), then `-` and the last
/// 6 hex characters of the room ID.
///
/// Each run of other characters becomes one hyphen. The name part has no
/// hyphen at its start or end. The hex characters are the random part of a
/// UUID v7. An ID with fewer than 6 hex characters (a test ID) gets zeros at
/// the start.
pub fn room_slug(room_name: &str, room_id: &RoomId) -> String {
    let mut name = String::new();
    for c in room_name.chars() {
        if c.is_ascii_alphanumeric() {
            name.push(c.to_ascii_lowercase());
        } else if !name.is_empty() && !name.ends_with('-') {
            name.push('-');
        }
    }
    // Each character is ASCII, so a byte index is a character index.
    name.truncate(MAX_NAME_PART);
    let name = name.trim_matches('-');
    let name = if name.is_empty() { "room" } else { name };
    let hex: Vec<char> = room_id
        .0
        .chars()
        .filter(char::is_ascii_hexdigit)
        .map(|c| c.to_ascii_lowercase())
        .collect();
    let tail: String = hex[hex.len().saturating_sub(ID_PART)..].iter().collect();
    format!("{name}-{tail:0>ID_PART$}")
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

    /// A UUID v7 room ID.
    const ROOM_ID: &str = "019b0a3e-7c1d-7f00-8a2b-4c5d6e7f8a9b";

    #[test]
    fn a_slug_is_the_name_in_lowercase_and_six_hex_characters_of_the_id() {
        assert_eq!(
            room_slug("Billing", &RoomId::from(ROOM_ID)),
            "billing-7f8a9b"
        );
        assert_eq!(
            room_slug("Invoice Export (v2)", &RoomId::from(ROOM_ID)),
            "invoice-export-v2-7f8a9b"
        );
    }

    #[test]
    fn a_unicode_name_keeps_only_ascii_letters_and_digits() {
        assert_eq!(
            room_slug("Café Über 東京 2", &RoomId::from(ROOM_ID)),
            "caf-ber-2-7f8a9b"
        );
        assert_eq!(room_slug("東京", &RoomId::from(ROOM_ID)), "room-7f8a9b");
    }

    #[test]
    fn an_empty_name_gives_room() {
        assert_eq!(room_slug("", &RoomId::from(ROOM_ID)), "room-7f8a9b");
        assert_eq!(room_slug(" -- ", &RoomId::from(ROOM_ID)), "room-7f8a9b");
    }

    #[test]
    fn a_long_name_gives_at_most_32_characters_before_the_id() {
        let name = "a".repeat(40) + &"b".repeat(40);
        assert_eq!(name.chars().count(), 80);
        let slug = room_slug(&name, &RoomId::from(ROOM_ID));
        assert_eq!(slug, format!("{}-7f8a9b", "a".repeat(32)));
        // A cut at a hyphen leaves no hyphen at the end of the name part.
        let slug = room_slug(&format!("{} tail", "x".repeat(31)), &RoomId::from(ROOM_ID));
        assert_eq!(slug, format!("{}-7f8a9b", "x".repeat(31)));
    }

    #[test]
    fn two_rooms_with_one_name_get_different_slugs() {
        let first = RoomId::new_v7();
        let second = RoomId::new_v7();
        assert_ne!(room_slug("Billing", &first), room_slug("Billing", &second));
        let a = plan("/r", "Billing", &first, "impl", None);
        let b = plan("/r", "Billing", &second, "impl", None);
        assert_ne!(a.path, b.path);
        assert_ne!(a.branch, b.branch);
    }

    #[test]
    fn a_short_id_gets_zeros() {
        assert_eq!(room_slug("x", &RoomId::from("r")), "x-000000");
        assert_eq!(room_slug("x", &RoomId::from("ab")), "x-0000ab");
    }

    #[test]
    fn a_branch_is_a_valid_ref_name() {
        let plan = plan(
            "/r",
            "Ünïcode -- room!",
            &RoomId::from(ROOM_ID),
            "impl-2",
            None,
        );
        assert_eq!(plan.branch, "aichatrooms/n-code-room-7f8a9b/impl-2");
        assert!(
            plan.branch
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '/')
        );
    }
}
