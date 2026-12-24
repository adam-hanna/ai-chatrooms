//! #459 (`docs/design-agent-view.md`, section 6.3): `ModeratorControl`, the
//! control tools `stop_turn`, `compact` and `restart` of the moderator.
//!
//! Issue 1 of #459 gives the contract only: the command answers
//! [`HubError::NotImplemented`]. Issue 4 writes the checks of section 6.3 in
//! their order, the guardrail of section 6.6 (`Store::control_count`), the
//! room event `ModeratorControl` (with `Hub::room_event`; see
//! `members.rs`, `logged_event`) and the signal to the supervisor
//! (`SupervisorLink::stop_turn` or `SupervisorLink::context_request`). The
//! hub never waits for the supervisor.

use super::actor::{After, Hub};
use super::{ControlAction, ControlReceipt, HubError};
use crate::model::MemberId;

impl Hub {
    /// `ModeratorControl`: a control tool of the moderator `caller` on the
    /// agent named `target`.
    ///
    /// The stub of issue 1: it reads and writes nothing.
    pub(super) async fn moderator_control(
        &mut self,
        caller: &MemberId,
        target: &str,
        action: ControlAction,
    ) -> Result<(ControlReceipt, After), HubError> {
        tracing::debug!(
            member = %caller,
            target_bytes = target.len(),
            action = action.kind().as_str(),
            "a control tool of the moderator is not implemented"
        );
        Err(HubError::NotImplemented("moderator_control"))
    }
}
