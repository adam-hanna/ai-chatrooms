//! #459 (`docs/design-agent-view.md`, section 6): the moderator tools
//! `stop_turn`, `compact` and `restart`. The bus checks the arguments (the
//! keep text with `check_keep_text`) and sends
//! `HubCommand::ModeratorControl` with the member of the token
//! (`HubHandle::moderator_control`). The hub makes the checks of section
//! 6.3 and answers before the action runs.
//!
//! Issue 1 of #459 gives the contract only: each tool answers that it is
//! not implemented. Issue 4 writes the tools.

use serde_json::Value;

use super::{MemberRef, ToolError, ToolOutcome};
use crate::hub::HubHandle;
use crate::model::ControlKind;
use crate::store::Store;

/// The control tool of `kind` for the member of a token.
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
    Err(stub_error(kind.as_str()))
}

/// The tool error of a stub of issue 1 of #459, for `read_turns` and the
/// control tools. Issues 3 and 4 remove it with the stubs.
pub(super) fn stub_error(tool: &str) -> ToolError {
    ToolError::new(format!("the tool {tool} is not implemented yet"))
}
