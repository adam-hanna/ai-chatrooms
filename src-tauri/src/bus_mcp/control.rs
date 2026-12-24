//! #459 (`docs/design-agent-view.md`, section 6): the moderator tools
//! `stop_turn`, `compact` and `restart`. The bus checks the arguments (the
//! keep text with `check_keep_text`) and sends
//! `HubCommand::ModeratorControl` with the member of the token
//! (`HubHandle::moderator_control`). The hub makes the checks of section
//! 6.3 and answers before the action runs.
//!
//! `tools::call` checks the session and the moderator before it calls this
//! file. Issue 1 of #459 gives the contract only: each tool answers the stub
//! error of this file. Issue 4 writes the tools, and replaces the stub and
//! its test.

use serde_json::Value;

use super::{MemberRef, ToolError, ToolOutcome};
use crate::hub::HubHandle;
use crate::model::ControlKind;
use crate::store::Store;

/// The control tool of `kind` for the member of a token. The caller is the
/// active moderator (`tools::call`).
///
/// The stub of issue 1: it reads nothing and sends no command.
pub(super) async fn control(
    hub: &HubHandle,
    store: &Store,
    member: &MemberRef,
    kind: ControlKind,
    args: Value,
) -> ToolOutcome {
    let _ = (hub, store, args);
    tracing::debug!(member = %member.member, tool = kind.as_str(), "a bus tool is a stub");
    Err(stub_error(kind))
}

/// The tool error of the stub of issue 1. Issue 4 removes it.
fn stub_error(kind: ControlKind) -> ToolError {
    ToolError::new(format!("the tool {kind} is not implemented yet"))
}

#[cfg(test)]
mod tests {
    //! The stub of issue 1 of #459. Issue 4 replaces these tests.

    use serde_json::json;

    use crate::bus_mcp::tools::testing::{Fixture, hub};
    use crate::bus_mcp::tools::{COMPACT, RESTART, STOP_TURN, call};

    /// The moderator gets the stub error of each control tool, and no
    /// command reaches the hub.
    #[tokio::test]
    async fn each_control_tool_answers_the_stub_error() {
        let fixture = Fixture::with_moderator().await;
        let (hub, mut rx) = hub();
        let moderator = fixture.member_ref(fixture.moderator.as_ref().unwrap());
        for (tool, args) in [
            (STOP_TURN, json!({"member": "impl"})),
            (COMPACT, json!({"member": "impl", "keep": "the task"})),
            (RESTART, json!({"member": "impl"})),
        ] {
            let error = call(
                &hub,
                &fixture.store,
                &fixture.tokens,
                &moderator,
                tool,
                args,
            )
            .await
            .unwrap_err();
            assert_eq!(
                error.message,
                format!("the tool {tool} is not implemented yet"),
                "{tool}"
            );
        }
        assert!(rx.try_recv().is_err(), "no call reached the hub");
    }
}
