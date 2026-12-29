//! The bus MCP server: it serves the bus tools to agents (PRD 9;
//! `docs/design.md`, section 5).
//!
//! The server named `room` binds to `127.0.0.1` on a random port. The URL of a
//! member is `http://127.0.0.1:<port>/mcp/<token>`. The token decides the room
//! and the member. No tool accepts a sender name: `from` is always the member
//! of the token. Tokens live in memory, as SHA-256 hashes only.
//!
//! This file is the contract. Issue #65 writes `tokens.rs`, `tools.rs` and
//! `server.rs`. #459 adds `turns.rs` (`read_turns`) and `control.rs` (the
//! control tools of the moderator; `docs/design-agent-view.md`, section 12).
//! Provider names stay out of this module.

use crate::drivers::BusUrl;
use crate::model::{MemberId, RoomId};

mod control;
pub mod server;
pub mod tokens;
pub mod tools;
mod turns;

pub use server::BusServer;

/// The name of the MCP server. Each CLI shows a bus tool as
/// `mcp__room__<tool>`.
pub const SERVER_NAME: &str = "room";

/// The member of a token.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MemberRef {
    pub member: MemberId,
    pub room: RoomId,
}

/// The supervisor gets member URLs through this trait.
pub trait BusEndpoints: Send + Sync {
    /// Makes a new token for the member and revokes its earlier token.
    ///
    /// # Errors
    ///
    /// [`BusError::NoRandom`] when the OS gives no random bytes. Then the
    /// earlier token is revoked also, and the member has no token.
    fn issue(&self, member: &MemberRef) -> Result<BusUrl, BusError>;
    /// Revokes the token of the member.
    fn revoke(&self, member: &MemberId);
    /// Issue #361 (PRD 12): `text` with each member token replaced by
    /// `tokens::TOKEN_MARK`. The bus server replaces each live token of its
    /// table, also with no path before it (`TokenTable::redact`). The
    /// default replaces only a token path in the token format
    /// (`tokens::redact_token_paths`).
    fn redact(&self, text: &str) -> String {
        tokens::redact_token_paths(text)
    }
}

/// The result of a bus tool: the JSON value of the result, or a tool error.
pub type ToolOutcome = Result<serde_json::Value, ToolError>;

/// A tool error: a normal MCP result with `isError: true` and one short text
/// that tells the agent what to do (`docs/design.md`, section 5.3).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct ToolError {
    pub message: String,
}

impl ToolError {
    /// A tool error with this text.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

/// An error of the bus server itself.
#[derive(Debug, thiserror::Error)]
pub enum BusError {
    /// The server cannot bind its port.
    #[error("cannot bind the bus server: {0}")]
    Bind(#[from] std::io::Error),
    /// The OS gave no random bytes for a member token.
    #[error("the OS gave no random bytes for a bus token: {0}")]
    NoRandom(String),
    /// The server failed after the start.
    #[error("the bus server failed: {0}")]
    Serve(String),
    /// The server is not written. The wave 0 (#56) stub returns it. The
    /// variant is permanent, so that issue #65 finishes in the files that it
    /// owns.
    #[error("not implemented: {0}")]
    NotImplemented(&'static str),
}
