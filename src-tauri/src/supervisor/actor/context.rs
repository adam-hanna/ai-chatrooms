//! The context effects of the member actor (`docs/design-m3.md`, section
//! 8): [`compact`] (`Effect::Compact`), [`measure`]
//! (`Effect::MeasureCompaction`), [`room_event`] (`Effect::RoomEvent`),
//! [`reset_seen`] (`Effect::ResetSeen`, with `Actor::card_revs`),
//! [`save_handoff`] (`Effect::SaveHandoff`), and the first turn `Handoff`
//! ([`handoff_first_turn`]).
//!
//! Wave 0 (#270) gives the stubs. Issue #279 writes them.

use super::Actor;
use crate::drivers::DriverError;
use crate::model::RoomEventKind;
use crate::supervisor::machine::Input;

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

/// `Effect::RoomEvent` through the hub.
pub(super) async fn room_event(actor: &mut Actor, kind: RoomEventKind) {
    tracing::debug!(member = %actor.id(), kind = kind.type_str(), "RoomEvent is not built");
}

/// `Effect::ResetSeen` with the revisions of the card of the process.
pub(super) async fn reset_seen(actor: &mut Actor) {
    let _ = actor.card_revs;
    tracing::debug!(member = %actor.id(), "ResetSeen is not built");
}

/// `Effect::SaveHandoff`: the note into the open session row.
pub(super) async fn save_handoff(actor: &mut Actor, note: String) {
    let _ = note;
    tracing::debug!(member = %actor.id(), "SaveHandoff is not built");
}

/// The text of the first turn `Handoff` and its copy for the `turns` row
/// (section 11.5): the note of the start facts and `last_done_seq`.
pub(super) async fn handoff_first_turn(actor: &mut Actor) -> Result<(String, String), DriverError> {
    let _ = actor;
    Err(DriverError::Unsupported("the handoff first turn (#279)"))
}
