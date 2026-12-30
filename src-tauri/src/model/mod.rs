//! Shared types: IDs, enums, rows and the payload types of the UI boundary
//! (`docs/design.md`, sections 2.1 and 8.1; `docs/design-m2.md`, section 3;
//! `docs/design-m3.md`, section 3).
//!
//! This module holds data and no logic. It imports nothing from the crate, so
//! that each other module can import it. It knows nothing about SQL, Tauri or a
//! provider.

mod approvals;
mod context;
mod enums;
mod events;
mod ids;
mod rows;
mod settings;
mod trust;
mod update;
mod view;
mod worktree;

pub use approvals::*;
pub use context::*;
pub use enums::*;
pub use events::*;
pub use ids::*;
pub use rows::*;
pub use settings::*;
pub use trust::*;
pub use update::*;
pub use view::*;
pub use worktree::*;

/// The largest body of a message, in bytes (PRD 7.1).
pub const MAX_BODY_BYTES: usize = 32 * 1024;

/// The most bytes of message bodies that one claim takes (PRD 7.4, "The size
/// limit"). A claim always takes at least one delivery; the rest stays
/// `pending` for the next turn. The store enforces it in `claim_deliveries`.
pub const MAX_TURN_INPUT_BYTES: usize = 64 * 1024;

/// The number of times that a delivery can go back to `pending` before it is
/// `failed` (PRD 7.4).
pub const MAX_DELIVERY_ATTEMPTS: u32 = 3;

/// The longest member name. A member name matches `[a-z0-9-]{1,24}`.
pub const MAX_NAME_LEN: usize = 24;

/// The name of the human member of each room.
pub const HUMAN_MEMBER_NAME: &str = "human";

/// The reserved name that means each agent of the room (PRD 9).
pub const ALL_MEMBERS: &str = "all";

/// The longest note of a route and the longest reason of a dismiss, in
/// characters (`docs/design-m2.md`, section 5.4).
pub const MAX_NOTE_CHARS: usize = 280;

/// The most active agents of one room (`docs/design-m2.md`, section 10).
pub const MAX_ROOM_AGENTS: usize = 12;

/// The default and the range of `CatchUp.count` for `LastMessages`
/// (`docs/design-m2.md`, section 5.7).
pub const DEFAULT_CATCH_UP_COUNT: u32 = 20;
pub const MAX_CATCH_UP_COUNT: u32 = 50;

/// M5: the most bytes of a body that a gate item shows to the moderator
/// (decision P6 of `docs/design-m5.md`). A gate delivery counts at most this
/// against [`MAX_TURN_INPUT_BYTES`].
pub const GATE_PREVIEW_BYTES: usize = 4 * 1024;

/// M5: the most gate items in one turn of the moderator (decision P6).
pub const MAX_GATE_ITEMS: usize = 10;

/// M5: the most bytes of the prompts of the active agents of one room
/// (decision P13). The hub refuses an edit over it and never cuts a prompt.
pub const MAX_ROSTER_PROMPT_BYTES: usize = 64 * 1024;

/// M5: the time in which the hub refuses a message that equals a refused
/// message of the same sender (decision P8), in milliseconds.
pub const REFUSED_RESEND_WINDOW: UnixMillis = 3_600_000;

/// M5: the name of the moderator of a new room when the user gives no other
/// (`docs/design-m5.md`, section 13.3).
pub const DEFAULT_MODERATOR_NAME: &str = "moderator";

/// M5: the role of the moderator row, and the key of its role default in
/// `AgentDefaults.roles` (`docs/design-m5.md`, sections 13.2 and 14).
pub const MODERATOR_ROLE: &str = "moderator";
