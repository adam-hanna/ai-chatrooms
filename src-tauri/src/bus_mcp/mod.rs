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
//! #563 adds the peer check of `server.rs` (#431;
//! `docs/design-agent-identity.md`, section 7) and [`BusEvent`]. Provider
//! names stay out of this module.

use crate::drivers::BusUrl;
use crate::model::{MemberId, RoomId};

mod control;
pub mod server;
pub mod tokens;
pub mod tools;
mod turns;

pub use server::{BusServer, PeerLookup, PeerRefusal, RefusedOwner};

/// The name of the MCP server. Each CLI shows a bus tool as
/// `mcp__room__<tool>`.
pub const SERVER_NAME: &str = "room";

/// New (#431): an event of the bus for the supervisor manager. The bus gives
/// it with `try_send` on one bounded channel that `state.rs` makes, and
/// drops it when the channel is full: the bus never waits for the
/// supervisor (`docs/design-agent-identity.md`, sections 7.5 and 9.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BusEvent {
    /// The bus refused a request with the valid token of `member`: the
    /// request did not come from the bound process. It holds no token, no
    /// address and no pid. No `PeerRefused` changes the state of a member.
    PeerRefused {
        member: MemberId,
        reason: PeerRefusal,
        owner: RefusedOwner,
        /// `true` when the bound process was not sealed yet (the start
        /// check of the driver reports such a refusal), or no process was
        /// bound.
        before_seal: bool,
    },
}

/// New (#431): the capacity of the channel of [`BusEvent`].
pub const BUS_EVENT_CAPACITY: usize = 64;

/// New (#431; `docs/design-agent-identity.md`, section 7.5, proposed): the
/// cause and the next step that a driver adds to the error of a failed bus
/// check when the bus refused a request of the CLI of the member
/// (`BusPeer::refused`).
pub const PEER_REFUSED_CAUSE: &str = "The app could not confirm that the bus connection comes \
     from the CLI of this agent. This can happen with a CLI that starts through another \
     program, with security software that sends local connections through its own process, \
     or with a proxy setting of the system. Install the native build of the CLI, or allow \
     local connections of the app, and start the agent again.";

/// New (#431): the message of a failed bus check of a driver: `message`, and
/// [`PEER_REFUSED_CAUSE`] after it when the bus refused a request of the CLI
/// (`refused`). With no refusal, the message of today.
pub fn with_peer_cause(message: String, refused: bool) -> String {
    if !refused {
        return message;
    }
    let message = message.trim_end();
    if message.is_empty() {
        return PEER_REFUSED_CAUSE.to_owned();
    }
    let stop = if message.ends_with('.') { "" } else { "." };
    format!("{message}{stop} {PEER_REFUSED_CAUSE}")
}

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
