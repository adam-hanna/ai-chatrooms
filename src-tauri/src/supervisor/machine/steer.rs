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
//!   open turn (rows 13 and 19). The hook returns each steered input that
//!   did not end with no attempt and no turn ID itself.
//!
//! The rules that this file keeps (section 7.6 and the notes of issues 2.1,
//! 2.2, 2.3 and 1.3 in `docs/design-m4-issues.md`):
//!
//! - **One call at a time.** `call` is the input of the open `ClaimUrgent`,
//!   then of its `Steer`. Each `ClaimUrgent` has a new input ID: the hub
//!   removes the revisions of its input, and the drivers match a steer by
//!   its ID.
//! - **"Can steer"** ([`can_steer`]): `running` in a delivery turn that the
//!   machine started and whose `TurnStarted` and `prompt` result came (not a
//!   turn of the CLI, not a first turn, not the handoff turn, no step), no
//!   pending driver call, no stop asked, no open permission request (the
//!   state is then `needs_approval`), `Capabilities.steer`, no `call`, no
//!   held steer, and no `release_owed` (section 6.3).
//! - **Each urgent input ends one time.** A steered input that a
//!   `TurnCompleted` lists is `done` in the one `FinishInputs` of that turn
//!   (the glue adds it). Each other end returns the input to `pending` with
//!   no attempt and **no turn ID** (a `Retry` with a turn ID would set
//!   `counted = 0` on the turn row): a refused steer, an `InputsCancelled`,
//!   an exit, a stop, the release of the API-key route, and the second time
//!   limit of a held steer. An input that no driver event names (the process
//!   exited, or the driver went) returns with no attempt.
//! - **A held steer** (row 15, one driver only): the CLI runs the steered input
//!   as the next turn after the `result` of the running turn. The member
//!   stays `running` with no turn, and the next `TurnStarted` is the turn of
//!   that input (row 16). It runs as one counted turn also past a pause or a
//!   limit (decision 8; the owner may change it). With `release_owed` it
//!   goes back to `pending` at once and the driver goes (row 15a).
//! - **A late held turn** (rows 16 and 21; the owner may change this rule):
//!   a held turn that starts after the interrupt of row 21. The interrupt of
//!   row 21 sets no stop flag (issue #352): `held_interrupted` records it.
//!   It counts and its input is `done` only when it ends `Completed`. An
//!   interrupted or failed end is the late effect of that interrupt: the
//!   input goes back to `pending` with no attempt, and the turn does not
//!   count ([`SteerTurnEnd::returned`]). A rate limit of that turn also
//!   gives the M2 hold.
//! - **Stop turn of the human wins.** The stop flag holds only a Stop turn
//!   of the human. Row 16 keeps it, also after row 21, and interrupts the
//!   held turn that started; the Stop turn rules then decide its end.
//! - **One transcript row for each delivery attempt that the model got**
//!   (section 7.7): the `steered` row of a steered input comes at the end
//!   of the turn that lists it, when the input ends `done` or with a counted
//!   attempt. A held input has no `steered` row: its text is the input of
//!   its own turn. An input that goes back to `pending` with no attempt
//!   (also from a rate-limited turn) has no row; it shows as the input of a
//!   later turn.
//!
//! The machine rules of `mod.rs` stay: no I/O, no clock (the time limit of a
//! held steer is a `WakeAt` with `MachineSetup::start_limit`), no body and
//! no text of the agent in a `Log` text or a `Debug` output.

use std::fmt;
use std::time::Duration;

use super::{Effect, Input, Machine, MachineSetup, SafeId, SafeIds, Turn};
use crate::drivers::{DriverError, DriverEvent, DriverResult, StopReason};
use crate::hub::TurnBatch;
use crate::model::{InputId, MemberState, Seq, TurnId};
use crate::store::InputOutcome;

/// The member warning of row 22 (section 7.6): the CLI did not run a held
/// steer in two time limits.
pub const HELD_STEER_LOST_TEXT: &str =
    "The CLI did not run an urgent message; the agent starts again";

/// The most inputs of returned calls that [`SteerPart`] keeps.
const RETURNED_KEPT: usize = 8;

/// The state of the steer rows (section 7.6). The name of the hold is
/// `steer_held`, so that it is not confused with the member state `held`.
#[derive(Default)]
pub struct SteerPart {
    /// An `Urgent` came while the member could not steer. `after_step`
    /// claims when the member can steer again; a normal claim of the
    /// member, or the end of a turn, clears it.
    want: bool,
    /// One claim or steer call at a time: the input of the open
    /// `ClaimUrgent`, then of its `Steer`.
    call: Option<InputId>,
    /// The steer stage of `call`: the turn that the steer went into, and the
    /// `seq` of each message of its batch. `None` in the claim stage.
    steering: Option<(TurnId, Vec<Seq>)>,
    /// Accepted steered inputs that did not end, in the order of the
    /// steers, with the `seq` of each message of their batch.
    steered: Vec<(InputId, Vec<Seq>)>,
    /// "Steer held": a `TurnCompleted` ended with a steered input that the
    /// CLI holds as its next turn. The machine has no clock: the time limit
    /// is a `WakeAt { at: None, after: start_limit }`, and the `Timer` after
    /// it is the limit. Note: `WakeAt` is the one wake timer of the actor;
    /// a new one replaces the timer of a hold.
    steer_held: bool,
    /// Row 21: the first time limit of the held steer passed, and the
    /// machine sent `Interrupt`. The next `Timer` is row 22. The interrupt
    /// of the machine is here, not in the stop flag of `control.rs`: that
    /// flag holds only a Stop turn of the human (issue #352).
    held_interrupted: bool,
    /// The turn of a held steer that started after the interrupt of row 21
    /// (a late held turn). Its end decides [`SteerTurnEnd::returned`].
    late: Option<TurnId>,
    /// The inputs of the calls that an aborted turn or a stop returned
    /// before their answers came (at most [`RETURNED_KEPT`]). A late
    /// `UrgentClaimed` or `Steered` of one of them changes nothing: its
    /// deliveries are already back in `pending`.
    returned: Vec<InputId>,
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

    /// A steered input is held as the next turn of the CLI (row 15). Stop
    /// turn (`control.rs`) treats it as a running turn (row 18).
    pub(super) fn steer_held(&self) -> bool {
        self.steer_held
    }

    /// The late held turn (rows 16 and 21), for the property model.
    #[cfg(test)]
    pub(super) fn late_turn(&self) -> Option<&TurnId> {
        self.late.as_ref()
    }

    fn steered_ids(&self) -> Vec<InputId> {
        self.steered.iter().map(|(id, _)| id.clone()).collect()
    }

    /// Takes `id` from `returned`: `true` when the answer of a returned
    /// call came.
    fn take_returned(&mut self, id: &InputId) -> bool {
        let before = self.returned.len();
        self.returned.retain(|returned| returned != id);
        self.returned.len() != before
    }

    fn remove(&mut self, id: &InputId) -> bool {
        let before = self.steered.len();
        self.steered.retain(|(steered, _)| steered != id);
        self.steered.len() != before
    }
}

impl fmt::Debug for SteerPart {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let steered = self.steered_ids();
        f.debug_struct("SteerPart")
            .field("want", &self.want)
            .field("call", &self.call.as_ref().map(|id| SafeId(id.as_str())))
            .field(
                "steering",
                &self
                    .steering
                    .as_ref()
                    .map(|(turn, seqs)| (SafeId(turn.as_str()), seqs)),
            )
            .field("steered", &SafeIds(&steered))
            .field("steer_held", &self.steer_held)
            .field("held_interrupted", &self.held_interrupted)
            .field(
                "late",
                &self.late.as_ref().map(|turn| SafeId(turn.as_str())),
            )
            .field("returned", &SafeIds(&self.returned))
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
    /// Rows 16 and 21: a late held turn ended interrupted or failed, and
    /// the human did not ask Stop turn. The glue returns the input of the
    /// turn and `finish` to `pending` with no attempt, with the turn ID (so
    /// the turn does not count), and the turn is no progress. A failed turn
    /// with a rate limit also gives the M2 hold: the hook sets it.
    pub returned: bool,
}

/// "Can steer" except the `call` condition (rows 1, 7 and 9).
///
/// Three conditions are safety checks that other rules cover today, so no
/// test fails without them: `cli_turn.is_none()` (a turn of the CLI never
/// runs beside a turn that began), `!steer_held` (a held steer has no open
/// turn) and `!turn.first` (a first turn keeps the member `starting`).
/// They stay, so that a later change of those rules does not open a steer.
fn can_steer_except_call(machine: &Machine) -> bool {
    machine.state == MemberState::Running
        && machine.capabilities.steer
        && machine.driver
        && machine.call.is_none()
        && machine.cli_turn.is_none()
        && !machine.stop_asked()
        && !machine.steer.steer_held
        && !machine.session.release_owed()
        && machine
            .turn
            .as_ref()
            .is_some_and(|turn| turn.begun && !turn.first && !turn.handoff && turn.id.is_some())
}

/// "Can steer", the condition of row 1.
fn can_steer(machine: &Machine) -> bool {
    machine.steer.call.is_none() && can_steer_except_call(machine)
}

/// The steered input `inputs` goes back to `pending` with no attempt and no
/// turn ID: it did not run, or no driver event will name it.
fn return_inputs(inputs: Vec<InputId>, out: &mut Vec<Effect>) {
    if inputs.is_empty() {
        return;
    }
    out.push(Effect::FinishInputs {
        inputs,
        turn: None,
        outcome: InputOutcome::Retry {
            count_attempt: false,
        },
    });
}

/// Row 1: `ClaimUrgent` with a new input ID.
fn claim(machine: &mut Machine, out: &mut Vec<Effect>) {
    let input = (machine.next_input_id)();
    machine.steer.call = Some(input.clone());
    machine.steer.steering = None;
    machine.steer.want = false;
    out.push(Effect::ClaimUrgent(input));
}

/// The rows of the inputs of section 7.6 (rows 1 to 13, 17).
pub(super) fn on_input(machine: &mut Machine, input: Input, out: &mut Vec<Effect>) {
    match input {
        Input::Urgent => on_urgent(machine, out),
        Input::UrgentClaimed(input, batch) => on_urgent_claimed(machine, input, batch, out),
        Input::Steered(input, result) => on_steered(machine, input, result, out),
        Input::Driver(DriverEvent::InputsCancelled { inputs }) => {
            on_inputs_cancelled(machine, &inputs, out);
        }
        Input::EffectFailed(Effect::ClaimUrgent(input)) => {
            if machine.steer.take_returned(&input) {
                Machine::log(out, "a failure of a returned urgent claim is ignored");
            } else if machine.steer.call.as_ref() == Some(&input)
                && machine.steer.steering.is_none()
            {
                // A failed claim changed nothing: claim again when the
                // member can steer.
                machine.steer.call = None;
                machine.steer.want = true;
                Machine::log(
                    out,
                    format!(
                        "the urgent claim {} failed; claim again",
                        SafeId(input.as_str())
                    ),
                );
            } else {
                Machine::log(out, "a failure of an old urgent claim is ignored");
            }
        }
        // The actor gives the result of a steer as `Steered`. A failed
        // `Steer` is a steer that did not run.
        Input::EffectFailed(Effect::Steer(input, _)) => on_steered(
            machine,
            input,
            Err(DriverError::Protocol("the steer failed".to_owned())),
            out,
        ),
        _ => Machine::log(out, "an input of the steer rows is ignored"),
    }
}

/// Rows 1 to 6.
fn on_urgent(machine: &mut Machine, out: &mut Vec<Effect>) {
    if can_steer(machine) {
        // Row 1.
        claim(machine, out);
        return;
    }
    match machine.state {
        // Row 5: as `Wake`; the normal claim takes the urgent delivery.
        MemberState::Idle => machine.on_wake(out),
        // Row 6.
        MemberState::Error | MemberState::Stopped => {
            Machine::log(out, "Urgent in error is ignored; the next claim takes it");
        }
        // Rows 2, 3 and 4: `after_step` claims when row 1 holds again; a
        // normal claim clears it.
        _ => {
            Machine::log(out, "Urgent: the member cannot steer now; it waits");
            machine.steer.want = true;
        }
    }
}

/// Rows 7, 8 and 9.
fn on_urgent_claimed(
    machine: &mut Machine,
    input: InputId,
    batch: Option<TurnBatch>,
    out: &mut Vec<Effect>,
) {
    let batch = batch.filter(|batch| !batch.items.is_empty());
    if machine.steer.take_returned(&input) {
        // An aborted turn or a stop returned this input already.
        Machine::log(out, "the answer of a returned urgent claim is ignored");
        return;
    }
    if machine.steer.call.as_ref() != Some(&input) || machine.steer.steering.is_some() {
        if batch.is_some() {
            // Not ours to steer: return its deliveries.
            Machine::log(
                out,
                format!(
                    "an urgent batch for the unknown input {} is returned",
                    SafeId(input.as_str())
                ),
            );
            return_inputs(vec![input], out);
        }
        return;
    }
    machine.steer.call = None;
    // Row 8: nothing to claim, or the room is paused or closed.
    let Some(batch) = batch else {
        return;
    };
    let turn = machine
        .turn
        .as_ref()
        .and_then(|turn| turn.id.clone())
        .filter(|_| can_steer_except_call(machine));
    match turn {
        Some(turn) => {
            // Row 7: the actor renders the text with a new marker.
            let seqs = batch.items.iter().map(|item| item.seq).collect();
            machine.steer.call = Some(input.clone());
            machine.steer.steering = Some((turn, seqs));
            out.push(Effect::Steer(input, batch));
        }
        None => {
            // Row 9: a stop was asked, a request opened, the turn ended, or
            // the driver went. The batch goes back with no attempt.
            Machine::log(
                out,
                format!(
                    "the urgent batch {} comes when the member cannot steer; it returns",
                    SafeId(input.as_str())
                ),
            );
            return_inputs(vec![input], out);
            machine.steer.want = true;
            if machine.state == MemberState::Idle {
                // The returned deliveries go in the next normal claim.
                machine.on_wake(out);
            }
        }
    }
}

/// Rows 10 to 13, and the row of `Protocol` and `NoSession` (the note under
/// the table of section 7.6).
fn on_steered(
    machine: &mut Machine,
    input: InputId,
    result: DriverResult<()>,
    out: &mut Vec<Effect>,
) {
    if machine.steer.take_returned(&input) {
        Machine::log(out, "the result of a returned steer is ignored");
        return;
    }
    if machine.steer.call.as_ref() != Some(&input) {
        Machine::log(
            out,
            format!(
                "Steered {} with no such steer call is ignored",
                SafeId(input.as_str())
            ),
        );
        return;
    }
    let Some((turn, seqs)) = machine.steer.steering.take() else {
        Machine::log(out, "Steered for an urgent claim is ignored");
        return;
    };
    machine.steer.call = None;
    // The turn of the steer still runs on the same driver.
    let live = machine
        .turn
        .as_ref()
        .is_some_and(|open| open.begun && open.id.as_ref() == Some(&turn));
    match result {
        // Rows 10 and 12: after a `Timeout` the line can be written; the
        // driver ends the input by the rules of section 7.2. The `steered`
        // row comes at the end of the turn that lists the input (7.7).
        Ok(()) | Err(DriverError::Timeout(_)) if live => {
            machine.steer.steered.push((input, seqs));
        }
        Ok(()) | Err(DriverError::Timeout(_)) => {
            // The turn ended before the result (the order of the actor
            // makes this rare): no event of that turn names the input.
            Machine::log(
                out,
                format!(
                    "the steer {} returned after its turn ended; it returns",
                    SafeId(input.as_str())
                ),
            );
            return_inputs(vec![input], out);
        }
        // Row 13: the write failed or the process is gone. No event names
        // the input: it returns with no attempt, and the exit rules of M1
        // drop the driver (design 2.2, "No call after `Exited`").
        Err(DriverError::Exited { code }) => {
            Machine::log(
                out,
                format!(
                    "the steer {} found the process gone; it returns",
                    SafeId(input.as_str())
                ),
            );
            return_inputs(vec![input], out);
            if live {
                if machine.call.is_some() {
                    machine.exit_seen = Some(code);
                } else {
                    machine.on_exit(code, out);
                }
            }
        }
        // Row 11 and the missing row: `NotSteerable`, `Unsupported`,
        // `TurnRunning`, `Protocol`, `NoSession` and each other error. The
        // driver wrote nothing.
        Err(error) => {
            Machine::log(
                out,
                format!(
                    "the steer {} was refused ({}); it returns",
                    SafeId(input.as_str()),
                    super::driver_error_name(&error)
                ),
            );
            return_inputs(vec![input], out);
        }
    }
}

/// Row 17: the CLI dropped or refused steered inputs before they started.
fn on_inputs_cancelled(machine: &mut Machine, inputs: &[InputId], out: &mut Vec<Effect>) {
    let known: Vec<InputId> = inputs
        .iter()
        .filter(|id| machine.steer.remove(id))
        .cloned()
        .collect();
    if known.len() != inputs.len() {
        Machine::log(
            out,
            format!(
                "InputsCancelled names {} inputs that are not steered; they are ignored",
                inputs.len() - known.len()
            ),
        );
        if let Some(turn) = machine.turn.as_ref()
            && inputs.contains(&turn.input)
        {
            // Review of PR #350, P3-3: no driver gives this order today. The
            // end of the turn decides the input.
            Machine::log(
                out,
                "InputsCancelled names the input of the running turn; its TurnCompleted decides it",
            );
        }
    }
    return_inputs(known, out);
    if machine.steer.steer_held && machine.steer.steered.is_empty() {
        // The held steer will not run: the member is `idle` and claims.
        Machine::log(out, "the held steer was cancelled");
        end_hold(machine);
        machine.become_idle(out);
    }
}

/// The hold ends with no turn: the stop of row 18 or 21 ends with it.
fn end_hold(machine: &mut Machine) {
    machine.steer.steer_held = false;
    machine.steer.held_interrupted = false;
    machine.end_stop();
}

/// Rows 14, 15 and 15a: called at the `TurnCompleted` of a turn that the
/// machine started (`open`, the turn that the glue took, with its ID `turn`,
/// its `stop` and its `inputs`), before the M1 effects of the turn.
pub(super) fn on_turn_completed(
    machine: &mut Machine,
    open: &Turn,
    turn: &TurnId,
    stop: StopReason,
    inputs: &[InputId],
    out: &mut Vec<Effect>,
) -> SteerTurnEnd {
    let finish: Vec<InputId> = machine
        .steer
        .steered_ids()
        .into_iter()
        .filter(|id| inputs.contains(id))
        .collect();
    for id in &finish {
        machine.steer.remove(id);
    }
    // Rows 16 and 21: the end of a late held turn. The stop flag holds only
    // a Stop turn of the human (the interrupt of row 21 sets no flag): with
    // it, the Stop turn rules apply (issue #352).
    let stopped = machine.stop_asked();
    let late = machine.steer.late.take_if(|late| late == turn).is_some();
    let returned = late && stop != StopReason::Completed && !stopped;
    // The M2 rate-limit rule (`docs/design-m2.md`, section 6.2): a failed
    // turn with a rate limit returns its inputs with no attempt, and the
    // member is `held` after it.
    let rate_limit = open
        .rate_limited
        .filter(|_| stop == StopReason::Failed && !stopped);
    if returned {
        Machine::log(
            out,
            format!(
                "the late held turn {} ended {} after the interrupt of the machine; its input returns",
                SafeId(turn.as_str()),
                stop.as_str()
            ),
        );
        if let Some(resets_at) = rate_limit {
            // Issue #352: the late turn keeps the M2 rule. The glue gives
            // the `FinishInputs` with no attempt, and `after_turn` gives
            // the hold.
            machine.note_rate_limit();
            machine.rate_hold_due = Some(resets_at);
        }
    } else if rate_limit.is_some() && inputs.contains(&open.input) {
        // Section 7.7 (issue #352): the steered inputs go back to `pending`
        // with no attempt, so they have no `steered` row. The model gets
        // them in a later turn, as its input.
        Machine::log(
            out,
            format!(
                "the rate-limited turn {} returns {} steered inputs with no row",
                SafeId(turn.as_str()),
                finish.len()
            ),
        );
    } else {
        // Section 7.7: the `steered` row of each input that ran in the turn,
        // one for each attempt that the model got (`done`, or a failed turn
        // that counts an attempt).
        for id in &finish {
            out.push(Effect::SteerTranscript {
                turn: turn.clone(),
                input: id.clone(),
            });
        }
    }
    if machine.steer.steered.is_empty() {
        // Row 14: the claim at the end of the turn takes each urgent
        // delivery that waits.
        machine.steer.want = false;
        return SteerTurnEnd {
            finish,
            held: false,
            returned,
        };
    }
    let left = machine.steer.steered_ids();
    if machine.session.release_owed() {
        // Row 15a (section 6.3): the held input never runs on the old
        // process. It returns before the gate drops the driver in this step.
        Machine::log(
            out,
            format!(
                "the turn {} ended with {} held steers; the release returns them",
                SafeId(turn.as_str()),
                left.len()
            ),
        );
        machine.steer.steered.clear();
        machine.steer.want = false;
        return_inputs(left, out);
        return SteerTurnEnd {
            finish,
            held: false,
            returned,
        };
    }
    // Row 15: the CLI runs the held input as its next turn.
    Machine::log(
        out,
        format!(
            "the turn {} ended ({}) with {} steers that it did not list: steer held",
            SafeId(turn.as_str()),
            stop.as_str(),
            left.len()
        ),
    );
    machine.steer.steer_held = true;
    machine.steer.held_interrupted = false;
    out.push(Effect::WakeAt {
        at: None,
        after: machine.steer.start_limit,
    });
    SteerTurnEnd {
        finish,
        held: true,
        returned,
    }
}

/// Row 16: the `TurnStarted` of a held steer. `true` when the hook took the
/// turn; then the M1 rows do not run.
pub(super) fn on_turn_started(machine: &mut Machine, turn: &TurnId, out: &mut Vec<Effect>) -> bool {
    if !machine.steer.steer_held || machine.turn.is_some() || machine.cli_turn.is_some() {
        return false;
    }
    if machine.steer.steered.is_empty() {
        // Not possible: row 17 ends a hold with no steered input.
        machine.steer.steer_held = false;
        return false;
    }
    let (input, seqs) = machine.steer.steered.remove(0);
    machine.steer.steer_held = false;
    if std::mem::take(&mut machine.steer.held_interrupted) {
        // Rows 16 and 21 (the owner may change this rule): the machine sent
        // its interrupt before this turn started. The interrupt of row 21
        // sets no stop flag, so a stop flag here is a Stop turn of the human
        // (row 18), and it stays. The end of the turn decides `returned`.
        machine.steer.late = Some(turn.clone());
    }
    Machine::log(
        out,
        format!(
            "TurnStarted {}: the turn of the held steer {}",
            SafeId(turn.as_str()),
            SafeId(input.as_str())
        ),
    );
    let mut open = Turn::new(input.clone(), false, seqs);
    open.id = Some(turn.clone());
    open.begun = true;
    machine.turn = Some(open);
    // Keep only the tool calls of the last turn for a late result.
    let last = machine.last_turn.clone();
    machine
        .tools
        .retain(|_, turn| Some(&*turn) == last.as_ref());
    out.push(Effect::BeginTurn {
        turn: turn.clone(),
        input: Some(input),
    });
    if machine.stop_asked() {
        // Row 18 (issue #352): the human asked Stop turn during the hold,
        // and the CLI started the held turn. The Stop turn of the human
        // wins: interrupt the turn that runs now. The earlier interrupt
        // came before this turn, and a repeat is harmless (design-m3 5.1).
        Machine::log(out, "the held turn started after Stop turn; interrupt it");
        out.push(Effect::Interrupt);
    }
    true
}

/// Rows 21 and 22: the time limit of a held steer. `true` when the `Timer`
/// was that limit; then the M1 rows do not run.
pub(super) fn on_timer(machine: &mut Machine, out: &mut Vec<Effect>) -> bool {
    if !machine.steer.steer_held {
        return false;
    }
    if !machine.steer.held_interrupted {
        // Row 21: `Interrupt` with `cancel_queued` (the drivers send it with
        // each interrupt). Then row 17 or row 16. Issue #352: the machine
        // sets no stop flag. `held_interrupted` records this interrupt, and
        // the stop flag holds only a Stop turn of the human, so that row 16
        // can keep it.
        machine.steer.held_interrupted = true;
        if machine.capabilities.interrupt {
            Machine::log(out, "the held steer did not start in its limit; interrupt");
            out.push(Effect::Interrupt);
        } else {
            Machine::log(
                out,
                "the held steer did not start in its limit; the driver cannot interrupt",
            );
        }
        out.push(Effect::WakeAt {
            at: None,
            after: machine.steer.start_limit,
        });
        return true;
    }
    if machine.call.is_some() {
        // No call runs while a steer is held. A defence: wait again.
        out.push(Effect::WakeAt {
            at: None,
            after: machine.steer.start_limit,
        });
        return true;
    }
    // Row 22: the held input goes back to `pending`, and a new process
    // takes the session (the machine starts no driver by itself after a
    // `DropDriver`, so the launch comes in the same step).
    Machine::log(
        out,
        "the held steer did not start in two limits; the agent starts again",
    );
    let held = machine.steer.steered_ids();
    machine.steer.steered.clear();
    end_hold(machine);
    return_inputs(held, out);
    out.push(Effect::MemberWarning(HELD_STEER_LOST_TEXT.to_owned()));
    machine.state = MemberState::Starting;
    machine.error = None;
    machine.hold = None;
    machine.set_status(out);
    let restarting = machine.restarting;
    machine.launch(restarting, out);
    true
}

/// At the end of each step: the held steer of a driver that the release
/// gate dropped (row 15a, section 6.3), then, with `want` and the condition
/// of row 1, one `ClaimUrgent`, and `want = false`.
pub(super) fn after_step(machine: &mut Machine, out: &mut Vec<Effect>) {
    if machine.steer.steer_held && machine.state != MemberState::Running {
        // `release_gate` (section 6.3) dropped the driver of a held steer.
        // The held input never runs on that process: it returns with no
        // attempt, before the `DropDriver` of the gate.
        let held = machine.steer.steered_ids();
        machine.steer.steered.clear();
        end_hold(machine);
        Machine::log(out, "the release dropped the driver of a held steer");
        if !held.is_empty() {
            let finish = Effect::FinishInputs {
                inputs: held,
                turn: None,
                outcome: InputOutcome::Retry {
                    count_attempt: false,
                },
            };
            match out
                .iter()
                .position(|effect| matches!(effect, Effect::DropDriver))
            {
                Some(at) => out.insert(at, finish),
                None => out.push(finish),
            }
        }
    }
    if !machine.steer.want {
        return;
    }
    if out.iter().any(|effect| matches!(effect, Effect::Claim(_))) {
        // The normal claim of this step takes each urgent delivery that
        // waits (rows 3 and 5).
        machine.steer.want = false;
        return;
    }
    if can_steer(machine) {
        claim(machine, out);
    }
}

/// Rows 13 and 19: the open turn ends with no `TurnCompleted` (an exit, an
/// error, a stop, a shutdown), or the driver goes. Each steered input that
/// did not end, the held input, and the input of an open call, return with
/// no attempt and no turn ID: no driver event will name them, and whether
/// the agent read them is not known. The exit rules of the turn input do
/// not apply to them.
pub(super) fn on_turn_aborted(machine: &mut Machine, out: &mut Vec<Effect>) {
    let mut inputs = machine.steer.steered_ids();
    machine.steer.steered.clear();
    machine.steer.steer_held = false;
    machine.steer.held_interrupted = false;
    machine.steer.late = None;
    if let Some(call) = machine.steer.call.take() {
        // The answer of the hub or of the driver comes next; its
        // deliveries go back now.
        machine.steer.steering = None;
        if machine.steer.returned.len() >= RETURNED_KEPT {
            machine.steer.returned.remove(0);
        }
        machine.steer.returned.push(call.clone());
        inputs.push(call);
    }
    if !inputs.is_empty() {
        Machine::log(
            out,
            format!(
                "the turn ended with no TurnCompleted; {} urgent inputs return",
                inputs.len()
            ),
        );
    }
    return_inputs(inputs, out);
}

#[cfg(test)]
mod tests {
    //! One test for each row of the table of section 7.6, with the input
    //! orders of the actor. The tests with the actor and the FakeDriver are
    //! in `tests/supervisor_steer.rs`.

    use super::super::{InputIdSource, step};
    use super::*;
    use crate::drivers::{Capabilities, PermissionRequest};
    use crate::hub::TurnItem;
    use crate::model::StopBy;
    use crate::model::{
        ApprovalId, HoldReason, MemberKind, MessageKind, PermissionId, Route, SessionId,
    };

    fn counter() -> InputIdSource {
        let mut n = 0u32;
        Box::new(move || {
            n += 1;
            InputId::from(format!("in-{n}").as_str())
        })
    }

    fn id(n: u32) -> InputId {
        InputId::from(format!("in-{n}").as_str())
    }

    fn turn(text: &str) -> TurnId {
        TurnId::from(text)
    }

    fn batch(seq: i64) -> TurnBatch {
        TurnBatch {
            room_name: "room".to_owned(),
            recipient_name: "a".to_owned(),
            items: vec![TurnItem {
                seq,
                from_name: "human".to_owned(),
                from_kind: MemberKind::Human,
                kind: MessageKind::Task,
                reply_to: None,
                body: "stop and look".to_owned(),
                routing: Default::default(),
            }],
            roster: None,
            brief: None,
            needs_routing: 0,
            you: None,
        }
    }

    fn main(effects: Vec<Effect>) -> Vec<Effect> {
        effects
            .into_iter()
            .filter(|effect| !matches!(effect, Effect::Log(_) | Effect::PermissionLog { .. }))
            .collect()
    }

    fn run(m: &mut Machine, input: Input) -> Vec<Effect> {
        main(step(m, input))
    }

    fn back(inputs: Vec<InputId>) -> Effect {
        Effect::FinishInputs {
            inputs,
            turn: None,
            outcome: InputOutcome::Retry {
                count_attempt: false,
            },
        }
    }

    fn completed(id: &str, stop: StopReason, inputs: Vec<InputId>) -> Input {
        Input::Driver(DriverEvent::TurnCompleted {
            turn_id: turn(id),
            stop,
            inputs,
        })
    }

    fn started(id: &str) -> Input {
        Input::Driver(DriverEvent::TurnStarted { turn_id: turn(id) })
    }

    fn cancelled(inputs: Vec<InputId>) -> Input {
        Input::Driver(DriverEvent::InputsCancelled { inputs })
    }

    fn has_claim(effects: &[Effect]) -> bool {
        effects.iter().any(|e| matches!(e, Effect::Claim(_)))
    }

    fn has_urgent_claim(effects: &[Effect]) -> bool {
        effects.iter().any(|e| matches!(e, Effect::ClaimUrgent(_)))
    }

    fn setup(steer: bool, interrupt: bool) -> MachineSetup {
        let mut setup = MachineSetup::with_session(Some(SessionId::from("s0")));
        setup.capabilities = Capabilities {
            steer,
            interrupt,
            permission_requests: true,
            ..Capabilities::default()
        };
        setup.start_limit = Duration::from_secs(60);
        setup
    }

    /// An idle member on `route`; the claim of `in-1` is open.
    fn idle_on(route: Route, interrupt: bool) -> Machine {
        let mut m = Machine::with_setup(setup(true, interrupt), counter());
        step(&mut m, Input::Begin);
        step(&mut m, Input::Resumed(Ok(())));
        step(
            &mut m,
            Input::Driver(DriverEvent::SessionReady {
                session_id: SessionId::from("s0"),
                route,
            }),
        );
        assert_eq!(m.state(), MemberState::Idle);
        m
    }

    /// A member that runs the delivery turn `t1` of the input `in-1`.
    fn running_on(route: Route) -> Machine {
        let mut m = idle_on(route, true);
        step(&mut m, Input::Claimed(id(1), Some(batch(1))));
        step(&mut m, Input::Prompted(id(1), Ok(turn("t1"))));
        step(&mut m, started("t1"));
        assert_eq!(m.state(), MemberState::Running);
        m
    }

    fn running() -> Machine {
        running_on(Route::Subscription)
    }

    /// `running` with the steered input `in-2` (seq 2) in the turn `t1`.
    fn steered() -> Machine {
        steered_on(Route::Subscription)
    }

    fn steered_on(route: Route) -> Machine {
        let mut m = running_on(route);
        assert_eq!(run(&mut m, Input::Urgent), vec![Effect::ClaimUrgent(id(2))]);
        assert_eq!(
            run(&mut m, Input::UrgentClaimed(id(2), Some(batch(2)))),
            vec![Effect::Steer(id(2), batch(2))]
        );
        // The `steered` row comes at the end of the turn (section 7.7).
        assert_eq!(run(&mut m, Input::Steered(id(2), Ok(()))), vec![]);
        m
    }

    /// Row 15: the turn `t1` ended with `in-2` held.
    fn held() -> Machine {
        held_on(Route::Subscription)
    }

    fn held_on(route: Route) -> Machine {
        let mut m = steered_on(route);
        let effects = run(&mut m, completed("t1", StopReason::Completed, vec![id(1)]));
        assert!(
            effects.contains(&Effect::FinishInputs {
                inputs: vec![id(1)],
                turn: Some(turn("t1")),
                outcome: InputOutcome::Done,
            }),
            "{effects:?}"
        );
        assert!(effects.contains(&Effect::WakeAt {
            at: None,
            after: Duration::from_secs(60),
        }));
        assert!(!has_claim(&effects), "{effects:?}");
        assert_eq!(m.state(), MemberState::Running);
        assert!(m.steer.steer_held());
        m
    }

    #[test]
    fn row_1_an_urgent_in_a_delivery_turn_claims_with_a_new_id() {
        let mut m = running();
        assert_eq!(run(&mut m, Input::Urgent), vec![Effect::ClaimUrgent(id(2))]);
        // Row 2: one call at a time.
        assert_eq!(run(&mut m, Input::Urgent), vec![]);
        // Row 8, then the `want` of row 2: a new ID for the next claim.
        assert_eq!(
            run(&mut m, Input::UrgentClaimed(id(2), None)),
            vec![Effect::ClaimUrgent(id(3))]
        );
        assert_eq!(run(&mut m, Input::UrgentClaimed(id(3), None)), vec![]);
    }

    #[test]
    fn row_1_no_steer_without_the_capability() {
        let mut m = Machine::with_setup(setup(false, true), counter());
        step(&mut m, Input::Begin);
        step(&mut m, Input::Resumed(Ok(())));
        step(
            &mut m,
            Input::Driver(DriverEvent::SessionReady {
                session_id: SessionId::from("s0"),
                route: Route::Subscription,
            }),
        );
        step(&mut m, Input::Claimed(id(1), Some(batch(1))));
        step(&mut m, Input::Prompted(id(1), Ok(turn("t1"))));
        step(&mut m, started("t1"));
        assert_eq!(run(&mut m, Input::Urgent), vec![]);
        // The end of the turn claims: that claim takes the urgent delivery.
        let effects = run(&mut m, completed("t1", StopReason::Completed, vec![id(1)]));
        assert!(has_claim(&effects), "{effects:?}");
        assert!(!has_urgent_claim(&effects), "{effects:?}");
    }

    #[test]
    fn row_1_no_steer_before_the_prompt_result_or_in_a_first_turn() {
        // The `TurnStarted` came, the `prompt` result did not.
        let mut m = idle_on(Route::Subscription, true);
        step(&mut m, Input::Claimed(id(1), Some(batch(1))));
        step(&mut m, started("t1"));
        assert_eq!(run(&mut m, Input::Urgent), vec![]);
        // The result comes: `after_step` claims.
        assert_eq!(
            run(&mut m, Input::Prompted(id(1), Ok(turn("t1")))),
            vec![Effect::ClaimUrgent(id(2))]
        );

        // A first turn (no session): no steer.
        let mut setup = setup(true, true);
        setup.facts.open_session = None;
        let mut m = Machine::with_setup(setup, counter());
        step(&mut m, Input::Begin);
        step(&mut m, Input::Started(Ok(SessionId::from("s1"))));
        let effects = run(
            &mut m,
            Input::Driver(DriverEvent::SessionReady {
                session_id: SessionId::from("s1"),
                route: Route::Subscription,
            }),
        );
        let Some(Effect::PromptFirstTurn(first, _)) = effects
            .iter()
            .find(|e| matches!(e, Effect::PromptFirstTurn(..)))
            .cloned()
        else {
            panic!("a first turn: {effects:?}");
        };
        step(&mut m, Input::Prompted(first.clone(), Ok(turn("t0"))));
        step(&mut m, started("t0"));
        // The first turn is a part of the start.
        assert_eq!(m.state(), MemberState::Starting);
        assert!(!has_urgent_claim(&run(&mut m, Input::Urgent)));
        // At its end the normal claim takes the urgent delivery.
        let effects = run(&mut m, completed("t0", StopReason::Completed, vec![first]));
        assert!(has_claim(&effects), "{effects:?}");
        assert!(!has_urgent_claim(&effects), "{effects:?}");
    }

    #[test]
    fn row_3_no_steer_in_a_turn_of_the_cli() {
        let mut m = idle_on(Route::Subscription, true);
        // The claim of `in-1` finds nothing; the CLI starts a turn.
        step(&mut m, Input::Claimed(id(1), None));
        step(&mut m, started("c1"));
        assert_eq!(m.state(), MemberState::Running);
        assert_eq!(run(&mut m, Input::Urgent), vec![]);
        let effects = run(&mut m, completed("c1", StopReason::Completed, vec![]));
        assert!(has_claim(&effects), "{effects:?}");
        assert!(!has_urgent_claim(&effects), "{effects:?}");
        assert!(!m.steer.want);
    }

    #[test]
    fn row_4_an_open_request_waits_and_after_step_claims_at_its_end() {
        let mut m = running();
        step(
            &mut m,
            Input::Driver(DriverEvent::PermissionRequest(Box::new(
                PermissionRequest {
                    id: PermissionId::from("p1"),
                    tool: "Bash".to_owned(),
                    input: serde_json::json!({}),
                    key: "p1".to_owned(),
                    note: None,
                    shell: None,
                },
            ))),
        );
        step(
            &mut m,
            Input::ApprovalOpened(PermissionId::from("p1"), Ok(ApprovalId::from("a1"))),
        );
        assert_eq!(m.state(), MemberState::NeedsApproval);
        assert_eq!(run(&mut m, Input::Urgent), vec![]);
        assert!(m.steer.want);
        let effects = run(
            &mut m,
            Input::Driver(DriverEvent::PermissionClosed {
                id: PermissionId::from("p1"),
            }),
        );
        assert_eq!(m.state(), MemberState::Running);
        assert!(effects.contains(&Effect::ClaimUrgent(id(2))), "{effects:?}");
        assert!(!m.steer.want);
    }

    #[test]
    fn row_4_a_request_that_opens_during_the_claim_returns_the_batch() {
        // Row 9: the answer of the hub comes when the member cannot steer.
        let mut m = running();
        run(&mut m, Input::Urgent);
        step(
            &mut m,
            Input::Driver(DriverEvent::PermissionRequest(Box::new(
                PermissionRequest {
                    id: PermissionId::from("p1"),
                    tool: "Bash".to_owned(),
                    input: serde_json::json!({}),
                    key: "p1".to_owned(),
                    note: None,
                    shell: None,
                },
            ))),
        );
        step(
            &mut m,
            Input::ApprovalOpened(PermissionId::from("p1"), Ok(ApprovalId::from("a1"))),
        );
        assert_eq!(
            run(&mut m, Input::UrgentClaimed(id(2), Some(batch(2)))),
            vec![back(vec![id(2)])]
        );
        assert!(m.steer.want);
    }

    #[test]
    fn row_4_starting_waits_and_the_claim_of_the_launch_takes_it() {
        let mut m = Machine::with_setup(setup(true, true), counter());
        step(&mut m, Input::Begin);
        assert_eq!(m.state(), MemberState::Starting);
        assert_eq!(run(&mut m, Input::Urgent), vec![]);
        step(&mut m, Input::Resumed(Ok(())));
        let effects = run(
            &mut m,
            Input::Driver(DriverEvent::SessionReady {
                session_id: SessionId::from("s0"),
                route: Route::Subscription,
            }),
        );
        assert!(has_claim(&effects), "{effects:?}");
        assert!(!has_urgent_claim(&effects), "{effects:?}");
        assert!(!m.steer.want);
    }

    #[test]
    fn row_4_a_stop_asked_waits_and_row_9_returns_the_batch() {
        let mut m = running();
        assert_eq!(run(&mut m, Input::Urgent), vec![Effect::ClaimUrgent(id(2))]);
        assert_eq!(
            run(&mut m, Input::StopTurn(StopBy::Human)),
            vec![Effect::Interrupt]
        );
        // Row 9: no steer after a stop.
        assert_eq!(
            run(&mut m, Input::UrgentClaimed(id(2), Some(batch(2)))),
            vec![back(vec![id(2)])]
        );
        assert_eq!(run(&mut m, Input::Urgent), vec![]);
        // The end of the turn claims as from idle; `want` ends there.
        let effects = run(
            &mut m,
            completed("t1", StopReason::Interrupted, vec![id(1)]),
        );
        assert!(has_claim(&effects), "{effects:?}");
        assert!(!has_urgent_claim(&effects), "{effects:?}");
        assert!(!m.steer.want);
    }

    #[test]
    fn row_4_a_step_waits_and_the_claim_at_its_end_takes_it() {
        let mut setup = setup(true, true);
        setup.capabilities.compact = true;
        let mut m = Machine::with_setup(setup, counter());
        step(&mut m, Input::Begin);
        step(&mut m, Input::Resumed(Ok(())));
        step(
            &mut m,
            Input::Driver(DriverEvent::SessionReady {
                session_id: SessionId::from("s0"),
                route: Route::Subscription,
            }),
        );
        step(&mut m, Input::Claimed(id(1), None));
        let effects = run(
            &mut m,
            Input::Context {
                request: crate::model::ContextRequest::Compact { keep: None },
                trigger: crate::model::ContextTrigger::Human,
            },
        );
        assert!(
            effects.iter().any(|e| matches!(e, Effect::Compact(_))),
            "{effects:?}"
        );
        assert_eq!(m.state(), MemberState::Compacting);
        assert_eq!(run(&mut m, Input::Urgent), vec![]);
        assert!(m.steer.want);
        let effects = run(&mut m, Input::CompactDone(Ok(())));
        assert!(has_claim(&effects), "{effects:?}");
        assert!(!has_urgent_claim(&effects), "{effects:?}");
        assert!(!m.steer.want);
    }

    #[test]
    fn row_4_release_owed_gives_no_steer() {
        let mut m = running_on(Route::ApiKey);
        step(&mut m, Input::ReleaseKeyRoute);
        assert!(m.session.release_owed());
        assert_eq!(run(&mut m, Input::Urgent), vec![]);
        let effects = run(&mut m, completed("t1", StopReason::Completed, vec![id(1)]));
        assert!(!has_urgent_claim(&effects), "{effects:?}");
        assert!(effects.contains(&Effect::DropDriver), "{effects:?}");
    }

    #[test]
    fn row_5_an_urgent_in_idle_claims_as_a_wake() {
        let mut m = idle_on(Route::Subscription, true);
        step(&mut m, Input::Claimed(id(1), None));
        assert_eq!(m.state(), MemberState::Idle);
        let effects = run(&mut m, Input::Urgent);
        assert!(has_claim(&effects), "{effects:?}");
        assert!(!has_urgent_claim(&effects), "{effects:?}");
    }

    #[test]
    fn row_6_an_urgent_in_stopped_does_nothing() {
        let mut m = idle_on(Route::Subscription, true);
        step(&mut m, Input::Stop { end_session: false });
        assert_eq!(m.state(), MemberState::Stopped);
        assert_eq!(run(&mut m, Input::Urgent), vec![]);
        assert!(!m.steer.want);
    }

    #[test]
    fn rows_7_and_10_and_14_one_finish_for_the_turn_and_the_steered_input() {
        let mut m = steered();
        let effects = run(
            &mut m,
            completed("t1", StopReason::Completed, vec![id(1), id(2)]),
        );
        let finishes: Vec<&Effect> = effects
            .iter()
            .filter(|e| matches!(e, Effect::FinishInputs { .. }))
            .collect();
        assert_eq!(
            finishes,
            vec![&Effect::FinishInputs {
                inputs: vec![id(1), id(2)],
                turn: Some(turn("t1")),
                outcome: InputOutcome::Done,
            }]
        );
        // Section 7.7: one `steered` row, in the turn, before its end.
        let row = effects.iter().position(|e| {
            *e == Effect::SteerTranscript {
                turn: turn("t1"),
                input: id(2),
            }
        });
        let end = effects
            .iter()
            .position(|e| matches!(e, Effect::EndTurn { .. }));
        assert!(row.is_some() && row < end, "{effects:?}");
        assert!(has_claim(&effects), "{effects:?}");
        assert!(!m.steer.steer_held());
        assert!(m.steer.steered.is_empty());
    }

    /// Section 7.7: a held input has no `steered` row; its text is the
    /// input of its own turn.
    #[test]
    fn a_held_input_has_no_steered_row() {
        let mut m = held();
        let effects = run(&mut m, started("t2"));
        let effects = [
            effects,
            run(&mut m, completed("t2", StopReason::Completed, vec![id(2)])),
        ]
        .concat();
        assert!(
            !effects
                .iter()
                .any(|e| matches!(e, Effect::SteerTranscript { .. })),
            "{effects:?}"
        );
    }

    /// Rows 21, then 16 (the owner may change this rule): the held turn
    /// starts after the interrupt of the machine. It runs with no stop flag:
    /// the interrupt of the machine sets none (issue #352).
    fn late_turn() -> Machine {
        late_turn_on(Route::Subscription)
    }

    fn late_turn_on(route: Route) -> Machine {
        let mut m = held_on(route);
        assert_eq!(
            run(&mut m, Input::Timer),
            vec![
                Effect::Interrupt,
                Effect::WakeAt {
                    at: None,
                    after: Duration::from_secs(60),
                },
            ]
        );
        assert!(!m.stop_asked());
        assert!(m.steer.held_interrupted);
        assert_eq!(
            run(&mut m, started("t2")),
            vec![Effect::BeginTurn {
                turn: turn("t2"),
                input: Some(id(2)),
            }]
        );
        assert!(!m.stop_asked());
        m
    }

    #[test]
    fn a_late_held_turn_that_completes_is_done_and_counts() {
        let mut m = late_turn();
        let effects = run(&mut m, completed("t2", StopReason::Completed, vec![id(2)]));
        assert!(
            effects.contains(&Effect::FinishInputs {
                inputs: vec![id(2)],
                turn: Some(turn("t2")),
                outcome: InputOutcome::Done,
            }),
            "{effects:?}"
        );
        assert!(has_claim(&effects), "{effects:?}");
    }

    #[test]
    fn a_late_held_turn_that_the_interrupt_ends_returns_its_input_with_no_attempt() {
        for stop in [StopReason::Interrupted, StopReason::Failed] {
            let mut m = late_turn();
            let effects = run(&mut m, completed("t2", stop, vec![id(2)]));
            let finishes: Vec<&Effect> = effects
                .iter()
                .filter(|e| matches!(e, Effect::FinishInputs { .. }))
                .collect();
            // The turn ID with no attempt: the turn does not count.
            assert_eq!(
                finishes,
                vec![&Effect::FinishInputs {
                    inputs: vec![id(2)],
                    turn: Some(turn("t2")),
                    outcome: InputOutcome::Retry {
                        count_attempt: false
                    },
                }],
                "{stop:?}"
            );
            assert!(has_claim(&effects), "{effects:?}");
        }
    }

    #[test]
    fn a_late_held_turn_takes_a_request_and_a_stop_of_the_human_as_normal() {
        // A request of the late turn is not denied: no stop flag.
        let mut m = late_turn();
        let effects = run(
            &mut m,
            Input::Driver(DriverEvent::PermissionRequest(Box::new(
                PermissionRequest {
                    id: PermissionId::from("p1"),
                    tool: "Bash".to_owned(),
                    input: serde_json::json!({}),
                    key: "p1".to_owned(),
                    note: None,
                    shell: None,
                },
            ))),
        );
        assert!(
            !effects
                .iter()
                .any(|e| matches!(e, Effect::AnswerPermission { .. })),
            "{effects:?}"
        );
        // A Stop turn of the human: the Stop turn rules (design-m3 10.2).
        let mut m = late_turn();
        assert_eq!(
            run(&mut m, Input::StopTurn(StopBy::Human)),
            vec![Effect::Interrupt]
        );
        let effects = run(&mut m, completed("t2", StopReason::Failed, vec![id(2)]));
        assert!(
            effects.contains(&Effect::FinishInputs {
                inputs: vec![id(2)],
                turn: Some(turn("t2")),
                outcome: InputOutcome::Done,
            }),
            "{effects:?}"
        );
    }

    /// Issue #352, item 1: a Stop turn of the human during the hold, before
    /// or after the interrupt of row 21, is not lost at row 16. The machine
    /// interrupts the held turn that started, and the Stop turn rules end
    /// it: `done` with the turn ID, also when it fails.
    #[test]
    fn a_stop_of_the_human_during_the_hold_wins_at_row_16() {
        for stop_first in [false, true] {
            for end in [StopReason::Interrupted, StopReason::Failed] {
                let mut m = held();
                if stop_first {
                    // Row 18, then row 21.
                    assert_eq!(
                        run(&mut m, Input::StopTurn(StopBy::Human)),
                        vec![Effect::Interrupt]
                    );
                    run(&mut m, Input::Timer);
                } else {
                    // Row 21, then row 18.
                    run(&mut m, Input::Timer);
                    assert_eq!(
                        run(&mut m, Input::StopTurn(StopBy::Human)),
                        vec![Effect::Interrupt]
                    );
                }
                assert!(m.stop_asked());
                // Row 16: the stop stays, and the started turn is stopped.
                assert_eq!(
                    run(&mut m, started("t2")),
                    vec![
                        Effect::BeginTurn {
                            turn: turn("t2"),
                            input: Some(id(2)),
                        },
                        Effect::Interrupt,
                    ],
                    "{stop_first} {end:?}"
                );
                assert!(m.stop_asked());
                let effects = run(&mut m, completed("t2", end, vec![id(2)]));
                let finishes: Vec<&Effect> = effects
                    .iter()
                    .filter(|e| matches!(e, Effect::FinishInputs { .. }))
                    .collect();
                assert_eq!(
                    finishes,
                    vec![&Effect::FinishInputs {
                        inputs: vec![id(2)],
                        turn: Some(turn("t2")),
                        outcome: InputOutcome::Done,
                    }],
                    "{stop_first} {end:?}"
                );
                assert!(!m.stop_asked());
                assert_eq!(m.state(), MemberState::Idle);
            }
        }
    }

    /// Row 16 with no Stop turn of the human gives no second interrupt.
    #[test]
    fn row_16_without_a_stop_does_not_interrupt() {
        let mut m = held();
        assert_eq!(
            run(&mut m, started("t2")),
            vec![Effect::BeginTurn {
                turn: turn("t2"),
                input: Some(id(2)),
            }]
        );
    }

    fn rate_limited() -> Input {
        Input::Driver(DriverEvent::Error {
            message: "limit".to_owned(),
            kind: crate::drivers::ErrorKind::RateLimited {
                resets_at: Some(9_000),
            },
            recoverable: false,
        })
    }

    /// Issue #352, item 2: the M2 rate-limit rule holds for a late held
    /// turn. Its input goes back with no attempt (with the turn ID, so the
    /// turn does not count), and the member is `held` with no claim.
    #[test]
    fn a_rate_limited_late_turn_sets_the_rate_hold() {
        let mut m = late_turn();
        run(&mut m, rate_limited());
        let effects = run(&mut m, completed("t2", StopReason::Failed, vec![id(2)]));
        let finishes: Vec<&Effect> = effects
            .iter()
            .filter(|e| matches!(e, Effect::FinishInputs { .. }))
            .collect();
        assert_eq!(
            finishes,
            vec![&Effect::FinishInputs {
                inputs: vec![id(2)],
                turn: Some(turn("t2")),
                outcome: InputOutcome::Retry {
                    count_attempt: false
                },
            }]
        );
        assert!(!has_claim(&effects), "{effects:?}");
        assert!(
            effects.iter().any(|e| matches!(e, Effect::WakeAt { .. })),
            "{effects:?}"
        );
        assert_eq!(m.state(), MemberState::Held);

        // An interrupted late turn with a rate limit: no M2 hold (the rule
        // is for a failed turn), as for each turn.
        let mut m = late_turn();
        run(&mut m, rate_limited());
        let effects = run(
            &mut m,
            completed("t2", StopReason::Interrupted, vec![id(2)]),
        );
        assert!(has_claim(&effects), "{effects:?}");
    }

    /// Issue #400: a rate-limited late held turn on the key route, with a
    /// release of the route during the turn. The end of the turn sets the
    /// M2 hold (#352), then the release drops the driver and launches it
    /// again in the same step (section 6.3). The hold stays over the launch,
    /// as for a reload (section 16, issue 1.3, "The gate launches the new
    /// driver"; #248): the member is `held` again at the end of the launch,
    /// and claims only at the `Timer` of the hold.
    #[test]
    fn a_rate_limited_late_turn_keeps_its_hold_over_the_release_of_the_key_route() {
        let mut m = late_turn_on(Route::ApiKey);
        run(&mut m, rate_limited());
        let effects = run(&mut m, Input::ReleaseKeyRoute);
        assert!(!effects.contains(&Effect::DropDriver), "{effects:?}");
        let effects = run(&mut m, completed("t2", StopReason::Failed, vec![id(2)]));
        assert!(
            effects.contains(&Effect::FinishInputs {
                inputs: vec![id(2)],
                turn: Some(turn("t2")),
                outcome: InputOutcome::Retry {
                    count_attempt: false
                },
            }),
            "{effects:?}"
        );
        let wake_at = effects
            .iter()
            .position(|e| matches!(e, Effect::WakeAt { .. }));
        let drop_at = effects.iter().position(|e| *e == Effect::DropDriver);
        assert!(
            wake_at.is_some() && drop_at.is_some() && wake_at < drop_at,
            "{effects:?}"
        );
        assert!(
            effects.contains(&Effect::Resume(SessionId::from("s0"))),
            "{effects:?}"
        );
        assert!(!has_claim(&effects), "{effects:?}");
        assert_eq!(m.state(), MemberState::Starting);

        // The launch ends: `held` again with the rate-limited hold, and no
        // claim.
        let mut effects = run(&mut m, Input::Resumed(Ok(())));
        effects.extend(run(
            &mut m,
            Input::Driver(DriverEvent::SessionReady {
                session_id: SessionId::from("s0"),
                route: Route::Subscription,
            }),
        ));
        assert!(!has_claim(&effects), "{effects:?}");
        assert_eq!(m.state(), MemberState::Held);
        assert_eq!(
            m.hold.map(|hold| hold.reason),
            Some(HoldReason::RateLimited)
        );
        assert!(has_claim(&run(&mut m, Input::Timer)));
    }

    fn rows(effects: &[Effect]) -> Vec<InputId> {
        effects
            .iter()
            .filter_map(|e| match e {
                Effect::SteerTranscript { input, .. } => Some(input.clone()),
                _ => None,
            })
            .collect()
    }

    /// Issue #352, item 3 (section 7.7): a steered input that a failed turn
    /// lists has its `steered` row only when the model got it in a counted
    /// attempt. A counted retry keeps the row (the next attempt shows the
    /// text again, as its input). A rate-limited turn returns it with no
    /// attempt: no row. A failed turn after Stop turn is `done`: the row.
    #[test]
    fn a_failed_turn_gives_the_steered_row_for_each_attempt_that_the_model_got() {
        // A counted retry: one row, and the same retry for both inputs.
        let mut m = steered();
        let effects = run(
            &mut m,
            completed("t1", StopReason::Failed, vec![id(1), id(2)]),
        );
        assert_eq!(rows(&effects), vec![id(2)]);
        assert!(
            effects.contains(&Effect::FinishInputs {
                inputs: vec![id(1), id(2)],
                turn: Some(turn("t1")),
                outcome: InputOutcome::Retry {
                    count_attempt: true
                },
            }),
            "{effects:?}"
        );

        // A rate limit: no attempt, no row, and the hold.
        let mut m = steered();
        run(&mut m, rate_limited());
        let effects = run(
            &mut m,
            completed("t1", StopReason::Failed, vec![id(1), id(2)]),
        );
        assert_eq!(rows(&effects), Vec::<InputId>::new());
        assert!(
            effects.contains(&Effect::FinishInputs {
                inputs: vec![id(1), id(2)],
                turn: Some(turn("t1")),
                outcome: InputOutcome::Retry {
                    count_attempt: false
                },
            }),
            "{effects:?}"
        );
        assert_eq!(m.state(), MemberState::Held);

        // A rate limit after Stop turn: `done`, with the row.
        let mut m = steered();
        run(&mut m, rate_limited());
        run(&mut m, Input::StopTurn(StopBy::Human));
        let effects = run(
            &mut m,
            completed("t1", StopReason::Failed, vec![id(1), id(2)]),
        );
        assert_eq!(rows(&effects), vec![id(2)]);

        // A rate-limited turn that does not list its own input (a fault of
        // the driver, issue #201): the steered input is `done`, with the row.
        let mut m = steered();
        run(&mut m, rate_limited());
        let effects = run(&mut m, completed("t1", StopReason::Failed, vec![id(2)]));
        assert_eq!(rows(&effects), vec![id(2)]);
        assert!(
            effects.contains(&Effect::FinishInputs {
                inputs: vec![id(2)],
                turn: None,
                outcome: InputOutcome::Done,
            }),
            "{effects:?}"
        );
    }

    #[test]
    fn row_9_a_batch_after_the_turn_ended_returns_with_no_attempt() {
        let mut m = running();
        run(&mut m, Input::Urgent);
        step(&mut m, completed("t1", StopReason::Completed, vec![id(1)]));
        assert_eq!(m.state(), MemberState::Idle);
        let effects = run(&mut m, Input::UrgentClaimed(id(2), Some(batch(2))));
        assert_eq!(effects.first(), Some(&back(vec![id(2)])), "{effects:?}");
    }

    #[test]
    fn rows_11_and_the_missing_row_a_refused_steer_returns_with_no_attempt() {
        for error in [
            DriverError::NotSteerable("no tool boundary"),
            DriverError::Unsupported("steer"),
            DriverError::TurnRunning,
            DriverError::Protocol("after shutdown".to_owned()),
            DriverError::NoSession,
        ] {
            let mut m = running();
            run(&mut m, Input::Urgent);
            run(&mut m, Input::UrgentClaimed(id(2), Some(batch(2))));
            assert_eq!(
                run(&mut m, Input::Steered(id(2), Err(error))),
                vec![back(vec![id(2)])]
            );
            assert!(m.steer.call.is_none());
            // The turn ends with no steered input: one finish, no hold.
            let effects = run(&mut m, completed("t1", StopReason::Completed, vec![id(1)]));
            assert!(has_claim(&effects), "{effects:?}");
        }
    }

    #[test]
    fn row_12_a_timeout_is_a_steer_and_the_exit_returns_it_with_no_attempt() {
        let mut m = running();
        run(&mut m, Input::Urgent);
        run(&mut m, Input::UrgentClaimed(id(2), Some(batch(2))));
        assert_eq!(
            run(
                &mut m,
                Input::Steered(id(2), Err(DriverError::Timeout(Duration::from_secs(2))))
            ),
            vec![]
        );
        assert_eq!(m.steer.steered_ids(), vec![id(2)]);
        let effects = run(&mut m, Input::Driver(DriverEvent::Exited { code: Some(1) }));
        // An input that did not run in the turn has no `steered` row.
        assert!(
            !effects
                .iter()
                .any(|e| matches!(e, Effect::SteerTranscript { .. })),
            "{effects:?}"
        );
        assert!(effects.contains(&back(vec![id(2)])), "{effects:?}");
        // The steered input is in no finish with a turn or an attempt.
        for effect in &effects {
            if let Effect::FinishInputs {
                inputs,
                turn,
                outcome,
            } = effect
                && inputs.contains(&id(2))
            {
                assert_eq!(turn, &None);
                assert_eq!(
                    outcome,
                    &InputOutcome::Retry {
                        count_attempt: false
                    }
                );
            }
        }
    }

    #[test]
    fn row_13_an_exited_steer_returns_and_runs_the_exit_row() {
        let mut m = running();
        run(&mut m, Input::Urgent);
        run(&mut m, Input::UrgentClaimed(id(2), Some(batch(2))));
        let effects = run(
            &mut m,
            Input::Steered(id(2), Err(DriverError::Exited { code: None })),
        );
        assert_eq!(effects.first(), Some(&back(vec![id(2)])), "{effects:?}");
        assert!(effects.contains(&Effect::DropDriver), "{effects:?}");
        assert_ne!(m.state(), MemberState::Running);
    }

    #[test]
    fn row_15_a_held_steer_keeps_the_member_running_with_no_call() {
        let mut m = held();
        // No claim, no prompt, no step while the steer is held.
        assert_eq!(run(&mut m, Input::Urgent), vec![]);
        assert_eq!(run(&mut m, Input::Wake), vec![]);
        assert_eq!(run(&mut m, Input::Retry), vec![]);
        // Row 16: the next `TurnStarted` is the turn of the held input.
        // The `want` of the `Urgent` above claims at once: the held turn
        // is a delivery turn that can be steered.
        assert_eq!(
            run(&mut m, started("t2")),
            vec![
                Effect::BeginTurn {
                    turn: turn("t2"),
                    input: Some(id(2)),
                },
                Effect::ClaimUrgent(id(3)),
            ]
        );
        assert!(!m.steer.steer_held());
        run(&mut m, Input::UrgentClaimed(id(3), None));
        let effects = run(&mut m, completed("t2", StopReason::Completed, vec![id(2)]));
        assert!(
            effects.contains(&Effect::FinishInputs {
                inputs: vec![id(2)],
                turn: Some(turn("t2")),
                outcome: InputOutcome::Done,
            }),
            "{effects:?}"
        );
        assert!(has_claim(&effects), "{effects:?}");
        assert_eq!(m.state(), MemberState::Idle);
    }

    #[test]
    fn row_15a_release_owed_returns_the_held_input_and_drops_the_driver() {
        let mut m = running_on(Route::ApiKey);
        run(&mut m, Input::Urgent);
        run(&mut m, Input::UrgentClaimed(id(2), Some(batch(2))));
        run(&mut m, Input::Steered(id(2), Ok(())));
        // The turn runs: the release waits for its end.
        let effects = run(&mut m, Input::ReleaseKeyRoute);
        assert!(!effects.contains(&Effect::DropDriver), "{effects:?}");
        let effects = run(&mut m, completed("t1", StopReason::Completed, vec![id(1)]));
        let back_at = effects.iter().position(|e| *e == back(vec![id(2)]));
        let drop_at = effects.iter().position(|e| *e == Effect::DropDriver);
        assert!(
            back_at.is_some() && drop_at.is_some() && back_at < drop_at,
            "{effects:?}"
        );
        assert!(!m.steer.steer_held());
        assert!(!effects.iter().any(|e| matches!(e, Effect::WakeAt { .. })));
    }

    #[test]
    fn row_15a_a_release_while_the_steer_is_held_returns_it_before_the_drop() {
        let mut m = running_on(Route::ApiKey);
        run(&mut m, Input::Urgent);
        run(&mut m, Input::UrgentClaimed(id(2), Some(batch(2))));
        run(&mut m, Input::Steered(id(2), Ok(())));
        step(&mut m, completed("t1", StopReason::Completed, vec![id(1)]));
        assert!(m.steer.steer_held());
        let effects = run(&mut m, Input::ReleaseKeyRoute);
        let back_at = effects.iter().position(|e| *e == back(vec![id(2)]));
        let drop_at = effects.iter().position(|e| *e == Effect::DropDriver);
        assert!(
            back_at.is_some() && drop_at.is_some() && back_at < drop_at,
            "{effects:?}"
        );
        assert!(!m.steer.steer_held());
    }

    #[test]
    fn row_17_inputs_cancelled_in_each_order() {
        // Before the `TurnCompleted` of a running turn.
        let mut m = steered();
        assert_eq!(run(&mut m, cancelled(vec![id(2)])), vec![back(vec![id(2)])]);
        let effects = run(&mut m, completed("t1", StopReason::Completed, vec![id(1)]));
        assert!(has_claim(&effects), "{effects:?}");
        assert!(!m.steer.steer_held());

        // After it: the held steer ends, and the member claims from idle.
        let mut m = held();
        let effects = run(&mut m, cancelled(vec![id(2)]));
        assert_eq!(effects.first(), Some(&back(vec![id(2)])), "{effects:?}");
        assert!(has_claim(&effects), "{effects:?}");
        assert_eq!(m.state(), MemberState::Idle);

        // An unknown or ended input changes nothing.
        assert_eq!(run(&mut m, cancelled(vec![id(2), id(9)])), vec![]);
    }

    #[test]
    fn row_17_several_steered_inputs_one_cancelled_one_held() {
        let mut m = steered();
        // A second steer into `t1`.
        assert_eq!(run(&mut m, Input::Urgent), vec![Effect::ClaimUrgent(id(3))]);
        run(&mut m, Input::UrgentClaimed(id(3), Some(batch(3))));
        run(&mut m, Input::Steered(id(3), Ok(())));
        step(&mut m, completed("t1", StopReason::Completed, vec![id(1)]));
        assert!(m.steer.steer_held());
        // One is cancelled; the hold stays for the other.
        assert_eq!(run(&mut m, cancelled(vec![id(2)])), vec![back(vec![id(2)])]);
        assert!(m.steer.steer_held());
        assert_eq!(
            run(&mut m, started("t2")),
            vec![Effect::BeginTurn {
                turn: turn("t2"),
                input: Some(id(3)),
            }]
        );
    }

    /// #459 (review of PR #469, P3-9): the rows of a stop are the same for
    /// a stop of the human and of the moderator.
    #[test]
    fn row_18_stop_turn_cancels_a_held_steer() {
        for by in [StopBy::Human, StopBy::Moderator] {
            let mut m = held();
            assert_eq!(run(&mut m, Input::StopTurn(by)), vec![Effect::Interrupt]);
            let effects = run(&mut m, cancelled(vec![id(2)]));
            assert_eq!(effects.first(), Some(&back(vec![id(2)])), "{effects:?}");
            assert_eq!(m.state(), MemberState::Idle);
            assert!(!m.stop_asked());
        }
    }

    /// #459 (review of PR #469, P3-9; AGENTS.md: a stop of a turn also
    /// cancels each steered message that has not started): a stop of the
    /// moderator in a turn with a steered message that the CLI did not
    /// start. The CLI cancels it, and it goes back with no attempt; the
    /// message of the turn ends `done`.
    #[test]
    fn row_18_a_stop_of_the_moderator_cancels_a_steer_that_did_not_start() {
        let mut m = steered();
        assert_eq!(
            run(&mut m, Input::StopTurn(StopBy::Moderator)),
            vec![Effect::Interrupt]
        );
        assert_eq!(
            m.stop_deny_reason(),
            super::super::approval::MODERATOR_STOP_REASON
        );
        assert_eq!(run(&mut m, cancelled(vec![id(2)])), vec![back(vec![id(2)])]);
        let effects = run(
            &mut m,
            completed("t1", StopReason::Interrupted, vec![id(1)]),
        );
        assert!(
            effects.contains(&Effect::FinishInputs {
                inputs: vec![id(1)],
                turn: Some(turn("t1")),
                outcome: InputOutcome::Done,
            }),
            "{effects:?}"
        );
        for effect in &effects {
            if let Effect::FinishInputs { inputs, .. } = effect {
                assert!(!inputs.contains(&id(2)), "{effects:?}");
            }
        }
        assert!(!m.steer.steer_held());
        assert!(!m.stop_asked());
    }

    #[test]
    fn row_18_stop_turn_after_the_held_turn_started_stops_it() {
        let mut m = held();
        run(&mut m, Input::StopTurn(StopBy::Human));
        // The CLI started the held turn before the interrupt.
        run(&mut m, started("t2"));
        let effects = run(
            &mut m,
            completed("t2", StopReason::Interrupted, vec![id(2)]),
        );
        assert!(
            effects.contains(&Effect::FinishInputs {
                inputs: vec![id(2)],
                turn: Some(turn("t2")),
                outcome: InputOutcome::Done,
            }),
            "{effects:?}"
        );
        assert!(!m.stop_asked());
    }

    #[test]
    fn row_18_stop_turn_with_a_started_steer_ends_both_inputs_done() {
        let mut m = steered();
        assert_eq!(
            run(&mut m, Input::StopTurn(StopBy::Human)),
            vec![Effect::Interrupt]
        );
        // After a stop, no steer goes out until the turn ends.
        assert_eq!(run(&mut m, Input::Urgent), vec![]);
        let effects = run(
            &mut m,
            completed("t1", StopReason::Interrupted, vec![id(1), id(2)]),
        );
        assert!(
            effects.contains(&Effect::FinishInputs {
                inputs: vec![id(1), id(2)],
                turn: Some(turn("t1")),
                outcome: InputOutcome::Done,
            }),
            "{effects:?}"
        );
    }

    #[test]
    fn row_19_removal_and_shutdown_return_the_held_input_with_no_attempt() {
        for input in [Input::Stop { end_session: false }, Input::Shutdown] {
            let mut m = held();
            let effects = run(&mut m, input);
            assert!(effects.contains(&back(vec![id(2)])), "{effects:?}");
            assert!(!m.steer.steer_held());
            for effect in &effects {
                if let Effect::FinishInputs {
                    inputs, outcome, ..
                } = effect
                {
                    assert!(
                        !inputs.contains(&id(2))
                            || *outcome
                                == InputOutcome::Retry {
                                    count_attempt: false
                                },
                        "{effects:?}"
                    );
                }
            }
        }
    }

    /// #371: a refused API key (as a login error) with a held steer, and
    /// with a steer in the running turn: each input goes back with no
    /// counted attempt, the member is in `error` with the kind of the
    /// event, and no claim and no timer of the held steer stay.
    #[test]
    fn a_credential_error_returns_each_steered_input_with_no_attempt() {
        use crate::drivers::ErrorKind;
        use crate::model::MemberErrorKind;
        for (kind, member_kind) in [
            (ErrorKind::LoginNeeded, MemberErrorKind::LoginNeeded),
            (ErrorKind::ApiKeyRefused, MemberErrorKind::ApiKeyRefused),
        ] {
            let event = || {
                Input::Driver(DriverEvent::Error {
                    message: "refused".to_owned(),
                    kind,
                    recoverable: false,
                })
            };
            for mut m in [held(), steered()] {
                let effects = run(&mut m, event());
                for effect in &effects {
                    if let Effect::FinishInputs { outcome, .. } = effect {
                        assert_eq!(
                            *outcome,
                            InputOutcome::Retry {
                                count_attempt: false
                            },
                            "{effects:?}"
                        );
                    }
                }
                let returned: Vec<&InputId> = effects
                    .iter()
                    .flat_map(|effect| match effect {
                        Effect::FinishInputs { inputs, .. } => inputs.iter().collect(),
                        _ => Vec::new(),
                    })
                    .collect();
                assert!(returned.contains(&&id(2)), "{kind:?}: {effects:?}");
                assert!(!m.steer.steer_held());
                assert!(
                    !effects
                        .iter()
                        .any(|e| matches!(e, Effect::WakeAt { .. } | Effect::Claim(_))),
                    "{effects:?}"
                );
                assert_eq!(m.state(), MemberState::Error);
                assert_eq!(m.status().error.map(|error| error.kind), Some(member_kind));
            }
        }
    }

    #[test]
    fn row_19_an_exit_with_a_held_steer_returns_it_with_no_attempt() {
        let mut m = held();
        let effects = run(&mut m, Input::Driver(DriverEvent::Exited { code: Some(1) }));
        assert!(effects.contains(&back(vec![id(2)])), "{effects:?}");
        assert!(!m.steer.steer_held());
        assert_ne!(m.state(), MemberState::Running);
    }

    #[test]
    fn rows_21_and_22_the_time_limit_of_a_held_steer() {
        let mut m = held();
        // Row 21.
        assert_eq!(
            run(&mut m, Input::Timer),
            vec![
                Effect::Interrupt,
                Effect::WakeAt {
                    at: None,
                    after: Duration::from_secs(60),
                },
            ]
        );
        // The interrupt of the machine is no Stop turn of the human.
        assert!(!m.stop_asked());
        assert!(m.steer.held_interrupted);
        // Row 22.
        let effects = run(&mut m, Input::Timer);
        assert_eq!(effects.first(), Some(&back(vec![id(2)])), "{effects:?}");
        assert!(
            effects.contains(&Effect::MemberWarning(HELD_STEER_LOST_TEXT.to_owned())),
            "{effects:?}"
        );
        assert!(effects.contains(&Effect::DropDriver), "{effects:?}");
        assert!(
            effects.iter().any(|e| matches!(e, Effect::Resume(_))),
            "{effects:?}"
        );
        assert_eq!(m.state(), MemberState::Starting);
        assert!(!m.steer.steer_held());
        assert!(!m.stop_asked());
    }

    #[test]
    fn row_21_with_no_interrupt_waits_for_the_second_limit() {
        let mut m = idle_on(Route::Subscription, false);
        step(&mut m, Input::Claimed(id(1), Some(batch(1))));
        step(&mut m, Input::Prompted(id(1), Ok(turn("t1"))));
        step(&mut m, started("t1"));
        run(&mut m, Input::Urgent);
        run(&mut m, Input::UrgentClaimed(id(2), Some(batch(2))));
        run(&mut m, Input::Steered(id(2), Ok(())));
        step(&mut m, completed("t1", StopReason::Completed, vec![id(1)]));
        assert_eq!(
            run(&mut m, Input::Timer),
            vec![Effect::WakeAt {
                at: None,
                after: Duration::from_secs(60),
            }]
        );
        let effects = run(&mut m, Input::Timer);
        assert_eq!(effects.first(), Some(&back(vec![id(2)])), "{effects:?}");
    }

    #[test]
    fn a_failed_claim_claims_again_with_a_new_id() {
        let mut m = running();
        run(&mut m, Input::Urgent);
        assert_eq!(
            run(&mut m, Input::EffectFailed(Effect::ClaimUrgent(id(2)))),
            vec![Effect::ClaimUrgent(id(3))]
        );
        // A failed `Steer` is a steer that did not run.
        run(&mut m, Input::UrgentClaimed(id(3), Some(batch(3))));
        assert_eq!(
            run(&mut m, Input::EffectFailed(Effect::Steer(id(3), batch(3)))),
            vec![back(vec![id(3)])]
        );
    }

    #[test]
    fn the_late_answer_of_a_returned_call_changes_nothing() {
        // The claim is open when the process exits.
        let mut m = running();
        run(&mut m, Input::Urgent);
        let effects = run(&mut m, Input::Driver(DriverEvent::Exited { code: Some(1) }));
        assert!(effects.contains(&back(vec![id(2)])), "{effects:?}");
        assert_eq!(
            run(&mut m, Input::UrgentClaimed(id(2), Some(batch(2)))),
            vec![]
        );

        // The steer is open when the process exits.
        let mut m = running();
        run(&mut m, Input::Urgent);
        run(&mut m, Input::UrgentClaimed(id(2), Some(batch(2))));
        let effects = run(&mut m, Input::Driver(DriverEvent::Exited { code: Some(1) }));
        assert!(effects.contains(&back(vec![id(2)])), "{effects:?}");
        assert_eq!(run(&mut m, Input::Steered(id(2), Ok(()))), vec![]);
    }

    #[test]
    fn a_batch_for_an_unknown_input_is_returned() {
        let mut m = running();
        assert_eq!(
            run(&mut m, Input::UrgentClaimed(id(7), Some(batch(7)))),
            vec![back(vec![id(7)])]
        );
    }

    #[test]
    fn the_debug_output_shows_no_text() {
        let m = held();
        let text = format!("{:?}", m.steer);
        assert!(!text.contains("stop and look"), "{text}");
    }
}
