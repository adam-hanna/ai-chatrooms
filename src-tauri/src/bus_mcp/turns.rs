//! #459 (`docs/design-agent-view.md`, section 5): the moderator tool
//! `read_turns`. It reads the turns of an agent from the store
//! (`Store::turns_from`), never from the hub, and writes nothing.
//!
//! Issue 1 of #459 gives the contract only: the tool answers that it is not
//! implemented. Issue 3 writes the arguments, the cuts, the budget of
//! `TURN_BUDGET_BYTES` with the turn heads, the notes, and the redaction of
//! each text with the token table (`TokenTable::redact`). Provider names
//! stay out of this module: a tool name of an agent is data.

use serde_json::Value;

use super::tokens::TokenTable;
use super::tools::READ_TURNS;
use super::{MemberRef, ToolOutcome};
use crate::store::Store;

/// `read_turns` for the member of a token.
///
/// The stub of issue 1: it reads nothing.
pub(super) async fn read_turns(
    store: &Store,
    tokens: &TokenTable,
    member: &MemberRef,
    args: Value,
) -> ToolOutcome {
    let _ = (store, tokens, args);
    tracing::debug!(member = %member.member, tool = READ_TURNS, "a bus tool is a stub");
    Err(super::control::stub_error(READ_TURNS))
}
