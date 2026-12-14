//! The steer effects of the member actor (`docs/design-m4.md`, sections 7.5
//! to 7.7): [`claim`] (`Effect::ClaimUrgent`), [`steer`] (`Effect::Steer`),
//! [`transcript`] (`Effect::SteerTranscript`, the `steered` row), and
//! [`stored_input`] (the stored text of a held steer for the `turns` row of
//! its own turn, row 16 of section 7.6).
//!
//! [`SteerHooks`] holds the state of this file in the actor.
//!
//! - **`claim`** calls `HubHandle::claim_urgent` with no time limit, as the
//!   claim of a turn: the hub answers or stops. The answer is
//!   `Input::UrgentClaimed`.
//! - **`steer`** renders the batch with a new marker (`render_steer_input`),
//!   keeps the copy with no marker, and calls `AgentDriver::steer` with
//!   `Actor::side_call`, which returns after the write. The result is
//!   `Input::Steered`. The text goes to a log only at debug level.
//!
//! Issue 3.1 fills this file. Until then no effect reaches the hub or the
//! driver: `claim` answers that nothing waits, and `steer` answers
//! `Unsupported`.

use super::Actor;
use crate::drivers::DriverError;
use crate::hub::TurnBatch;
use crate::model::{InputId, TurnId};
use crate::supervisor::machine::Input;

/// The steer state of the actor.
#[derive(Debug, Default)]
pub(super) struct SteerHooks {}

/// `Effect::ClaimUrgent`: the urgent claim of the hub. The answer is
/// `Input::UrgentClaimed`.
pub(super) async fn claim(actor: &mut Actor, input: InputId) {
    let _ = &actor.steer_hooks;
    actor.ready.push_back(Input::UrgentClaimed(input, None));
}

/// `Effect::Steer`: renders the batch, keeps its stored copy, and calls
/// `steer` of the driver next to the pending call. The result is
/// `Input::Steered`.
pub(super) async fn steer(actor: &mut Actor, input: InputId, batch: TurnBatch) {
    let _ = (&actor.steer_hooks, batch);
    actor.ready.push_back(Input::Steered(
        input,
        Err(DriverError::Unsupported("steer")),
    ));
}

/// `Effect::SteerTranscript`: the `steered` row of the turn `turn`, with the
/// payload `{ "inputId", "text" }` (the stored copy with no marker).
pub(super) async fn transcript(actor: &mut Actor, turn: TurnId, input: InputId) {
    let _ = (&actor.steer_hooks, turn, input);
    tracing::debug!(member = %actor.id(), "SteerTranscript is not built yet");
}

/// The stored text of the steered input `input`, for the `turns` row of the
/// turn of a held steer (row 16). `None`: not a steered input.
pub(super) fn stored_input(actor: &Actor, input: &InputId) -> Option<String> {
    let _ = (&actor.steer_hooks, input);
    None
}
