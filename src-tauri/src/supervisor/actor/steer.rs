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
//!   `Input::UrgentClaimed` (`None` for `Claim::Nothing` and
//!   `Claim::Held`). A hub error is a failed effect, with the backoff of
//!   design 4.2.
//! - **`steer`** renders the batch with a new marker (`render_steer_input`),
//!   keeps the copy with no marker, and calls `AgentDriver::steer` with
//!   `Actor::side_call`, which returns after the write. The result is
//!   `Input::Steered`. The text goes to a log only at debug level. The
//!   order rule of section 7.6: the result goes to `ready` before the actor
//!   reads the next driver event.
//! - **`transcript`** writes the `steered` row of section 7.7 into the
//!   turn of the steer, with the stored copy (no marker: a Full auto agent
//!   can read the database).

use std::collections::VecDeque;

use serde_json::json;

use super::Actor;
use crate::drivers::{DriverError, TurnInput};
use crate::hub::{Claim, TurnBatch};
use crate::model::{InputId, TurnEventKind, TurnId};
use crate::supervisor::machine::{Effect, Input};
use crate::supervisor::turn_input::{TurnMarker, redact_marker_with, render_steer_input};

/// The most stored copies that the actor keeps. Each steer adds one; a held
/// steer needs its copy at its own turn, which comes right after the turn of
/// the steer.
const STORED_KEPT: usize = 16;

/// The steer state of the actor: the stored copy (no marker) of each recent
/// steered input. `Debug` shows the input IDs and the lengths only.
#[derive(Default)]
pub(super) struct SteerHooks {
    stored: VecDeque<(InputId, String)>,
}

impl std::fmt::Debug for SteerHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let stored: Vec<(&str, usize)> = self
            .stored
            .iter()
            .map(|(id, text)| (id.as_str(), text.len()))
            .collect();
        f.debug_struct("SteerHooks")
            .field("stored", &stored)
            .finish()
    }
}

impl SteerHooks {
    fn keep(&mut self, input: InputId, stored: String) {
        self.stored.retain(|(id, _)| *id != input);
        if self.stored.len() >= STORED_KEPT {
            self.stored.pop_front();
        }
        self.stored.push_back((input, stored));
    }

    fn get(&self, input: &InputId) -> Option<&str> {
        self.stored
            .iter()
            .find(|(id, _)| id == input)
            .map(|(_, text)| text.as_str())
    }
}

/// `Effect::ClaimUrgent`: the urgent claim of the hub. The answer is
/// `Input::UrgentClaimed`.
pub(super) async fn claim(actor: &mut Actor, input: InputId) {
    // No time limit and no drop: the hub answers or stops (design 4.2).
    let answer = actor
        .ctx
        .hub
        .claim_urgent(actor.id().clone(), input.clone())
        .await;
    match answer {
        Ok(claim) => {
            actor.effect_ok("ClaimUrgent");
            let batch = match claim {
                Claim::Batch(batch) => Some(batch),
                Claim::Nothing | Claim::Held(_) => None,
            };
            actor
                .ready
                .push_back(Input::UrgentClaimed(input, batch));
        }
        Err(error) => actor.effect_failed(Effect::ClaimUrgent(input), &error),
    }
}

/// `Effect::Steer`: renders the batch, keeps its stored copy, and calls
/// `steer` of the driver next to the pending call. The result is
/// `Input::Steered`.
pub(super) async fn steer(actor: &mut Actor, input: InputId, batch: TurnBatch) {
    let marker = match TurnMarker::random() {
        Ok(marker) => marker,
        Err(error) => {
            tracing::error!(member = %actor.id(), %error, "the OS random source failed");
            let error = DriverError::Protocol(format!(
                "the steered input cannot be built: no random marker: {error}"
            ));
            actor.ready.push_back(Input::Steered(input, Err(error)));
            return;
        }
    };
    let text = render_steer_input(&batch, &marker);
    let stored = redact_marker_with(&text, &marker);
    tracing::debug!(
        member = %actor.id(),
        input = %input,
        text = %stored,
        "the steered input"
    );
    actor.steer_hooks.keep(input.clone(), stored);
    let turn_input = TurnInput {
        id: input.clone(),
        text,
    };
    let result = actor
        .side_call(move |driver| driver.steer(turn_input))
        .await;
    if let Err(error) = &result {
        tracing::info!(
            member = %actor.id(),
            input = %input,
            error = crate::supervisor::machine::driver_error_name(error),
            "the steer did not reach the turn"
        );
    }
    actor.ready.push_back(Input::Steered(input, result));
}

/// `Effect::SteerTranscript`: the `steered` row of the turn `turn`, with the
/// payload `{ "inputId", "text" }` (the stored copy with no marker). A
/// failure is a failed record: the machine only logs it.
pub(super) async fn transcript(actor: &mut Actor, turn: TurnId, input: InputId) {
    // The text rows of the turn come first, so that the rows keep the order
    // of the turn.
    actor.flush_text().await;
    let text = actor.steer_hooks.get(&input).unwrap_or_default().to_owned();
    let payload = json!({ "inputId": input, "text": text });
    let idx = actor.turn_log(&turn).next_idx;
    match actor
        .supervisor_store
        .append_turn_event(&turn, idx, TurnEventKind::Steered, &payload)
        .await
    {
        Ok(()) => {
            actor.turn_log(&turn).next_idx = idx.saturating_add(1);
            actor.effect_ok("SteerTranscript");
        }
        Err(error) => {
            actor.effect_failed(Effect::SteerTranscript { turn, input }, &error);
        }
    }
}

/// The stored text of the steered input `input`, for the `turns` row of the
/// turn of a held steer (row 16). `None`: not a steered input.
pub(super) fn stored_input(actor: &Actor, input: &InputId) -> Option<String> {
    actor.steer_hooks.get(input).map(str::to_owned)
}
