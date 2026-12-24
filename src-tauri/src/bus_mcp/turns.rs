//! #459 (`docs/design-agent-view.md`, section 5): the moderator tool
//! `read_turns`. It reads the turns of an agent from the store
//! (`Store::turns_from`), never from the hub, and writes nothing.
//!
//! `tools::call` checks the session and the moderator before it calls this
//! file. Issue 1 of #459 gives the contract only: the tool answers the stub
//! error of this file. Issue 3 writes the arguments, the cuts, the budget of
//! `TURN_BUDGET_BYTES` with the turn heads, the notes, and the redaction of
//! each text with the token table (`TokenTable::redact`), and replaces the
//! stub and its test. Provider names stay out of this module: a tool name of
//! an agent is data.

use serde_json::Value;

use super::tokens::TokenTable;
use super::tools::READ_TURNS;
use super::{MemberRef, ToolError, ToolOutcome};
use crate::store::Store;

/// `read_turns` for the member of a token. The caller is the active
/// moderator (`tools::call`).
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
    Err(stub_error())
}

/// The tool error of the stub of issue 1. Issue 3 removes it.
fn stub_error() -> ToolError {
    ToolError::new(format!("the tool {READ_TURNS} is not implemented yet"))
}

#[cfg(test)]
mod tests {
    //! The stub of issue 1 of #459. Issue 3 replaces these tests.

    use serde_json::json;

    use super::*;
    use crate::bus_mcp::tools::call;
    use crate::bus_mcp::tools::testing::{Fixture, hub};

    /// The moderator gets the stub error, and no command reaches the hub.
    #[tokio::test]
    async fn read_turns_answers_the_stub_error() {
        let fixture = Fixture::with_moderator().await;
        let (hub, mut rx) = hub();
        let moderator = fixture.member_ref(fixture.moderator.as_ref().unwrap());
        let error = call(
            &hub,
            &fixture.store,
            &fixture.tokens,
            &moderator,
            READ_TURNS,
            json!({"member": "impl"}),
        )
        .await
        .unwrap_err();
        assert_eq!(error.message, "the tool read_turns is not implemented yet");
        assert!(rx.try_recv().is_err(), "no call reached the hub");
    }
}
