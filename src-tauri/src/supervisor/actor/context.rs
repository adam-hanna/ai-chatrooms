//! The context effects of the member actor (`docs/design-m3.md`, section
//! 8): [`compact`] (`Effect::Compact`), [`measure`]
//! (`Effect::MeasureCompaction`), [`reset_seen`] (`Effect::ResetSeen`, with
//! `Actor::card_revs`), and the first turn `Handoff`
//! ([`handoff_first_turn`]). `mod.rs` does `Effect::RoomEvent` and
//! `Effect::EndSessionWithNote` itself (wave 0).
//!
//! [`ContextHooks`] holds the state of this file in the actor.
//!
//! Wave 0 (#270) gives the stubs. Issue #279 writes them.

use super::Actor;
use crate::drivers::DriverError;
use crate::supervisor::machine::Input;

/// The context state of the actor.
#[derive(Debug, Default)]
pub(super) struct ContextHooks {}

/// `Effect::Compact`: `compact` of the driver as a pending call. The result
/// is `Input::CompactDone`.
pub(super) async fn compact(actor: &mut Actor, keep: Option<String>) {
    let _ = keep;
    actor
        .ready
        .push_back(Input::CompactDone(Err(DriverError::Unsupported(
            "compact (#279)",
        ))));
}

/// `Effect::MeasureCompaction` through the hub.
pub(super) async fn measure(actor: &mut Actor, after: u64) {
    let _ = after;
    tracing::debug!(member = %actor.id(), "MeasureCompaction is not built");
}

/// `Effect::ResetSeen` with the revisions of the card of the process.
pub(super) async fn reset_seen(actor: &mut Actor) {
    let _ = (&actor.card_revs, &actor.context_hooks);
    tracing::debug!(member = %actor.id(), "ResetSeen is not built");
}

/// The text of the first turn `Handoff` and its copy for the `turns` row
/// (section 11.5): the note of the start facts and `last_done_seq`.
pub(super) async fn handoff_first_turn(actor: &mut Actor) -> Result<(String, String), DriverError> {
    let _ = actor;
    Err(DriverError::Unsupported("the handoff first turn (#279)"))
}
