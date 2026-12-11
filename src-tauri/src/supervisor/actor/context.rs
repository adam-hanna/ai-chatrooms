//! The context effects of the member actor (`docs/design-m3.md`, section
//! 8): [`compact`] (`Effect::Compact`), [`measure`]
//! (`Effect::MeasureCompaction`), [`reset_seen`] (`Effect::ResetSeen`, with
//! `Actor::card_revs`), the first turn `Handoff` ([`handoff_first_turn`]),
//! and the member of a room event of the machine ([`own_event`]). `mod.rs`
//! does `Effect::RoomEvent` and `Effect::EndSessionWithNote` itself (wave 0).
//!
//! [`ContextHooks`] holds the state of this file in the actor.
//!
//! No log line above debug holds the keep text, the note or a summary of the
//! CLI (PRD 12).

use std::time::Duration;

use super::{Actor, CallEnd};
use crate::drivers::DriverError;
use crate::model::{MemberId, RoomEventKind};
use crate::store::StoreError;
use crate::supervisor::machine::{Effect, Input};
use crate::supervisor::turn_input::{FirstTurn, TurnMarker, redact_marker_with, render_first_turn};

/// The time limit of one `compact` call. The CLI makes a summary request,
/// which takes seconds for a small context (`docs/drivers.md`, #6) and
/// longer for a large one. A call that does not end in it is dropped, and
/// the driver is poisoned (design 2.2): the member restarts.
pub const COMPACT_LIMIT: Duration = Duration::from_secs(10 * 60);

/// The context state of the actor.
#[derive(Debug, Default)]
pub(super) struct ContextHooks {}

/// The room event `kind` with the member `member`. The machine does not know
/// the ID of its member (`machine::context`), and a member reports a room
/// event only about itself (section 11.2).
pub(super) fn own_event(kind: RoomEventKind, member: &MemberId) -> RoomEventKind {
    let member = member.clone();
    match kind {
        RoomEventKind::Compacted {
            cause,
            trigger,
            before_tokens,
            after_tokens,
            ..
        } => RoomEventKind::Compacted {
            member,
            cause,
            trigger,
            before_tokens,
            after_tokens,
        },
        RoomEventKind::CompactionFailed { trigger, .. } => {
            RoomEventKind::CompactionFailed { member, trigger }
        }
        RoomEventKind::Restarted {
            reason, trigger, ..
        } => RoomEventKind::Restarted {
            member,
            reason,
            trigger,
        },
        RoomEventKind::RestartFailed { .. } => RoomEventKind::RestartFailed { member },
        other => other,
    }
}

/// `Effect::Compact`: `compact` of the driver as a pending call. The result
/// is `Input::CompactDone`. The machine gives it only while no turn runs.
pub(super) async fn compact(actor: &mut Actor, keep: Option<String>) {
    let Some(slot) = actor.driver.clone() else {
        actor
            .ready
            .push_back(Input::CompactDone(Err(DriverError::NoSession)));
        return;
    };
    if actor.poisoned {
        // Only `shutdown` is valid on this driver (see `begin_prompt`).
        actor
            .ready
            .push_back(Input::CompactDone(Err(DriverError::Exited { code: None })));
        return;
    }
    if actor.pending.is_some() {
        tracing::error!(member = %actor.id(), "a compaction while a call is pending is refused");
        actor
            .ready
            .push_back(Input::CompactDone(Err(DriverError::Protocol(
                "the supervisor refused a compaction while a call was pending".to_owned(),
            ))));
        return;
    }
    tracing::info!(member = %actor.id(), keep = keep.is_some(), "the compaction starts");
    let limit = COMPACT_LIMIT;
    let sleep = actor.ctx.clock.sleep_until(actor.ctx.clock.now() + limit);
    actor
        .issue_call(Box::pin(async move {
            let mut driver = slot.lock_owned().await;
            tokio::select! {
                result = driver.compact(keep) => CallEnd::done(Input::CompactDone(result)),
                () = sleep => CallEnd::dropped(Input::CompactDone(Err(DriverError::Timeout(limit)))),
            }
        }))
        .await;
}

/// `Effect::MeasureCompaction` through the hub (section 11.2).
pub(super) async fn measure(actor: &mut Actor, after: u64) {
    let result = actor
        .ctx
        .hub
        .measure_compaction(actor.id().clone(), after)
        .await;
    match result {
        Ok(()) => actor.effect_ok("MeasureCompaction"),
        Err(error) => actor.effect_failed(Effect::MeasureCompaction(after), &error),
    }
}

/// `Effect::ResetSeen` with the revisions of the card of the process
/// (section 8.5).
pub(super) async fn reset_seen(actor: &mut Actor) {
    let _ = &actor.context_hooks;
    let result = actor
        .ctx
        .hub
        .reset_seen(actor.id().clone(), actor.card_revs)
        .await;
    match result {
        Ok(()) => actor.effect_ok("ResetSeen"),
        Err(error) => actor.effect_failed(Effect::ResetSeen, &error),
    }
}

/// The text of the first turn `Handoff` and its copy for the `turns` row
/// (section 11.5): the note of the start facts and `last_done_seq`. The
/// store gives the note of the newest ended row both in the same actor (the
/// old row ended with it) and after a crash (section 6.5).
pub(super) async fn handoff_first_turn(actor: &mut Actor) -> Result<(String, String), DriverError> {
    let read_failed = |error: StoreError| {
        DriverError::Protocol(format!("the handoff first turn cannot be built: {error}"))
    };
    let facts = actor
        .supervisor_store
        .start_facts(&actor.member.id)
        .await
        .map_err(read_failed)?;
    let Some(note) = facts.handoff_note else {
        return Err(DriverError::Protocol(
            "the handoff first turn cannot be built: the store has no handoff note".to_owned(),
        ));
    };
    let since_seq = actor
        .ctx
        .store
        .last_done_seq(&actor.member.id)
        .await
        .map_err(read_failed)?;
    let marker = TurnMarker::random().map_err(|error| {
        DriverError::Protocol(format!(
            "the handoff first turn cannot be built: no random marker: {error}"
        ))
    })?;
    let first = FirstTurn::Handoff {
        room_name: actor.room.name.clone(),
        note,
        since_seq,
    };
    let text = render_first_turn(&first, &marker);
    let stored = redact_marker_with(&text, &marker);
    tracing::debug!(member = %actor.id(), text = %stored, "the handoff first turn");
    Ok((text, stored))
}
