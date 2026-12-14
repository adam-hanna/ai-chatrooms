//! The steer rows of the state machine: urgent messages (`docs/design-m4.md`,
//! section 7.6; PRD F4, 6.1, 7.4).
//!
//! `mod.rs` calls each hook of this file at the place of the table "The hook
//! points" of section 7.6:
//!
//! - [`on_input`]: the inputs `Urgent`, `UrgentClaimed`, `Steered`, the
//!   failures of the effects `ClaimUrgent` and `Steer` (as
//!   `Input::EffectFailed`), and the driver event `InputsCancelled` (as
//!   `Input::Driver`).
//! - [`on_turn_completed`]: the `TurnCompleted` of a turn that the machine
//!   started, before the M1 effects of the turn. The [`SteerTurnEnd`] that
//!   it returns gives the steered inputs that join the one `FinishInputs` of
//!   the turn (section 7.4), and keeps the member `running` for a held steer
//!   (row 15).
//! - [`on_turn_started`]: each `TurnStarted`, before the M1 rows. `true`:
//!   the hook took the turn (row 16), and the M1 rows do not run.
//! - [`on_timer`]: each `Timer`, before the M1 rows. `true`: the timer was
//!   the time limit of a held steer (rows 21 and 22).
//! - [`after_step`]: at the end of each step, after `advance`.
//! - [`on_turn_aborted`]: an exit, an error, a stop or a shutdown ends the
//!   open turn. The steered inputs that it returns join the finish of the
//!   input of the turn, so that the M1 rules decide their attempt (rows 13
//!   and 19).
//!
//! The machine rules of `mod.rs` stay: no I/O, no clock (the deadline of a
//! held steer comes from `Limits` through the actor), no body and no text of
//! the agent in a `Log` text or a `Debug` output.
//!
//! Issue 3.1 fills this file. Until then each hook keeps the M3 behaviour:
//! no steer. An `Urgent` only logs (the `wake` before it claims the urgent
//! delivery as a normal delivery), and a batch of an urgent claim goes back
//! to `pending` with no attempt.

use std::collections::BTreeSet;
use std::fmt;
use std::time::Duration;

use super::{Effect, Input, Machine, MachineSetup, SafeId, SafeIds};
use crate::drivers::{DriverEvent, StopReason};
use crate::model::{InputId, TurnId};
use crate::store::InputOutcome;

/// The state of the steer rows (section 7.6). The name of the hold is
/// `steer_held`, so that it is not confused with the member state `held`.
#[derive(Default)]
pub struct SteerPart {
    /// An `Urgent` came while the member could not steer.
    want: bool,
    /// One claim or steer call at a time.
    call: Option<InputId>,
    /// Accepted steered inputs that did not end.
    steered: BTreeSet<InputId>,
    /// "Steer held": a `TurnCompleted` ended with a steered input that the
    /// CLI holds as its next turn. The machine has no clock: the time limit
    /// is a `WakeAt { at: None, after: start_limit }`, and the `Timer` after
    /// it is the limit. Note: `WakeAt` is the one wake timer of the actor;
    /// a new one replaces the timer of a hold.
    steer_held: bool,
    /// `Limits::start` of the supervisor (`MachineSetup::start_limit`).
    start_limit: Duration,
}

impl SteerPart {
    pub(super) fn new(setup: &MachineSetup) -> Self {
        Self {
            start_limit: setup.start_limit,
            ..Self::default()
        }
    }
}

impl fmt::Debug for SteerPart {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let steered: Vec<InputId> = self.steered.iter().cloned().collect();
        f.debug_struct("SteerPart")
            .field("want", &self.want)
            .field("call", &self.call.as_ref().map(|id| SafeId(id.as_str())))
            .field("steered", &SafeIds(&steered))
            .field("steer_held", &self.steer_held)
            .field("start_limit", &self.start_limit)
            .finish()
    }
}

/// What the steer rows decide at the end of a turn (section 7.6, rows 14,
/// 15 and 15a).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SteerTurnEnd {
    /// The steered inputs that ended in the turn: they join the one
    /// `FinishInputs` of the turn (section 7.4).
    pub finish: Vec<InputId>,
    /// Row 15: the CLI holds a steered input as its next turn. The member
    /// stays `running` and does not claim.
    pub held: bool,
}

/// The rows of the inputs of section 7.6 (rows 1 to 13, 17).
pub(super) fn on_input(machine: &mut Machine, input: Input, out: &mut Vec<Effect>) {
    let _ = &machine.steer;
    match input {
        Input::Urgent => Machine::log(
            out,
            "Urgent: no steer yet; the claim takes the urgent delivery as a normal delivery",
        ),
        Input::UrgentClaimed(input, Some(_)) => {
            // No steer yet: the deliveries go back with no attempt.
            out.push(Effect::FinishInputs {
                inputs: vec![input],
                turn: None,
                outcome: InputOutcome::Retry {
                    count_attempt: false,
                },
            });
        }
        Input::UrgentClaimed(_, None) => {}
        Input::Steered(input, _) => Machine::log(
            out,
            format!(
                "Steered {} is ignored until the steer is built",
                SafeId(input.as_str())
            ),
        ),
        Input::Driver(DriverEvent::InputsCancelled { .. }) => {
            Machine::log(out, "InputsCancelled is ignored until the steer is built");
        }
        _ => Machine::log(out, "an input of the steer rows is ignored"),
    }
}

/// Rows 14, 15 and 15a: called at the `TurnCompleted` of a turn that the
/// machine started (`turn`, with its `stop` and its `inputs`), before the M1
/// effects of the turn.
pub(super) fn on_turn_completed(
    machine: &mut Machine,
    turn: &TurnId,
    stop: StopReason,
    inputs: &[InputId],
    out: &mut Vec<Effect>,
) -> SteerTurnEnd {
    let _ = (&machine.steer, turn, stop, inputs, out);
    SteerTurnEnd::default()
}

/// Row 16: the `TurnStarted` of a held steer. `true` when the hook took the
/// turn; then the M1 rows do not run.
pub(super) fn on_turn_started(machine: &mut Machine, turn: &TurnId, out: &mut Vec<Effect>) -> bool {
    let _ = (&machine.steer, turn, out);
    false
}

/// Rows 21 and 22: the time limit of a held steer. `true` when the `Timer`
/// was that limit; then the M1 rows do not run.
pub(super) fn on_timer(machine: &mut Machine, out: &mut Vec<Effect>) -> bool {
    let _ = (&machine.steer, out);
    false
}

/// At the end of each step: with `want` and the condition of row 1, one
/// `ClaimUrgent`, and `want = false`.
pub(super) fn after_step(machine: &mut Machine, out: &mut Vec<Effect>) {
    let _ = (&machine.steer, out);
}

/// Rows 13 and 19: the open turn ends with no `TurnCompleted` (an exit, an
/// error, a stop, a shutdown). Returns the steered inputs that end with it;
/// they join the finish of the input of the turn.
pub(super) fn on_turn_aborted(machine: &mut Machine, out: &mut Vec<Effect>) -> Vec<InputId> {
    let _ = (&machine.steer, out);
    Vec::new()
}
