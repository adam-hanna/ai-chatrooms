//! The context of a member in the state machine: the meter, compaction and
//! restart with handoff (`docs/design-m3.md`, section 8; PRD F5, 8.4, 8.5,
//! 11.4).
//!
//! `mod.rs` calls these hooks:
//!
//! - [`Machine::on_context`] for `Input::Context`.
//! - [`Machine::on_usage`] and [`Machine::on_compacted`] for the driver
//!   events `Usage` and `Compacted`, in each state.
//! - [`Machine::due_context_step`] at each step to `idle` or `held`, after
//!   `due_apply_step` and before the claim.
//! - [`Machine::on_compact_result`] for `CompactDone` (`mod.rs` took the
//!   call), and [`Machine::on_compact_result_in_error`] for a `CompactDone`
//!   that comes while the member is in `error`.
//! - [`Machine::on_handoff_turn_end`] at the end of the handoff request turn,
//!   with its joined text, and [`Machine::on_handoff_turn_aborted`] when an
//!   exit, a stop or a shutdown ends that turn.
//! - [`Machine::on_handoff_done`] when `EndSessionWithNote` succeeded,
//!   before `mod.rs` starts the new session (the room event `Restarted`),
//!   and [`Machine::on_handoff_end_failed`] when it failed (the old session
//!   stays open).
//! - [`Machine::on_input_turn_end`] after the inputs of a delivery turn are
//!   finished (the threshold, the keep text), and [`Machine::keep_text`] for
//!   the `TurnExtras` of each `Prompt`.
//!
//! The sequences of section 6.4 are in `mod.rs`: `issue_compact`,
//! `prompt_handoff` and `restart_with_handoff`. The room events of this file
//! go out as `Effect::RoomEvent`, which `mod.rs` and the actor handle. [`ContextPart`] holds the
//! state of this file (the meter, the queued request, the keep text).
//!
//! Wave 0 (#270) gives the stubs, with the behaviour of M2: `Usage` goes to
//! the transcript, and a compaction is only logged. Issue #279 writes the
//! rows.

use super::{Effect, Machine, MachineSetup};
use crate::drivers::{DriverEvent, DriverResult, StopReason};
use crate::model::{
    ContextReport, ContextRequest, ContextTrigger, MemberState, QueuedContext, TurnId,
};
use crate::store::StoreError;
use crate::supervisor::SupervisorError;

/// The context state of the machine.
#[derive(Debug, Default)]
pub struct ContextPart;

impl ContextPart {
    pub(super) fn new(setup: &MachineSetup) -> Self {
        let _ = setup;
        Self
    }

    /// The meter of `MemberStatus.context`.
    pub(super) fn report(&self) -> Option<ContextReport> {
        None
    }

    /// The request of `MemberStatus.queued`.
    pub(super) fn queued(&self) -> Option<QueuedContext> {
        None
    }
}

impl Machine {
    /// `Input::Context` (section 8.2).
    pub(super) fn on_context(
        &mut self,
        request: ContextRequest,
        trigger: ContextTrigger,
        out: &mut Vec<Effect>,
    ) {
        let _ = (request, trigger);
        out.push(Effect::Reply(Err(SupervisorError::NotImplemented)));
    }

    /// A `Usage` event (section 8.1).
    pub(super) fn on_usage(&mut self, event: DriverEvent, out: &mut Vec<Effect>) {
        self.transcript(event, out);
    }

    /// A `Compacted` event, of each cause (sections 8.3 and 8.4).
    pub(super) fn on_compacted(&mut self, event: DriverEvent, out: &mut Vec<Effect>) {
        let _ = event;
        Self::log(out, "Compacted is not handled yet");
    }

    /// A queued compaction or restart at the step to `idle` (section 8.2).
    /// Returns `true` when it started a step.
    pub(super) fn due_context_step(&mut self, out: &mut Vec<Effect>) -> bool {
        let _ = (&self.context, out);
        false
    }

    /// The result of `compact` (section 8.3).
    pub(super) fn on_compact_result(&mut self, result: DriverResult<()>, out: &mut Vec<Effect>) {
        let _ = result;
        Self::log(out, "CompactDone with no compaction step");
        self.become_idle(out);
    }

    /// The end of the handoff request turn (section 8.6): `mod.rs` ended the
    /// turn row. `text` is the joined text of the turn.
    pub(super) fn on_handoff_turn_end(
        &mut self,
        turn: TurnId,
        stop: StopReason,
        text: String,
        out: &mut Vec<Effect>,
    ) {
        let _ = (turn, stop, text);
        Self::log(out, "the handoff turn ended; handoff is not built");
        self.after_turn(out);
    }

    /// A `CompactDone` while the member is in `error`: `mod.rs` took the
    /// call, and the member stays in `error`.
    pub(super) fn on_compact_result_in_error(
        &mut self,
        result: DriverResult<()>,
        out: &mut Vec<Effect>,
    ) {
        let _ = result;
        Self::log(out, "CompactDone after the member error");
    }

    /// An exit, a stop or a shutdown ended the handoff request turn (section
    /// 8.6, step 4). `mod.rs` ended the turn row and sets the state; this
    /// hook only records the end of the step.
    pub(super) fn on_handoff_turn_aborted(&mut self, stop: StopReason, out: &mut Vec<Effect>) {
        let _ = stop;
        Self::log(out, "the handoff turn was aborted");
    }

    /// `EndSessionWithNote` succeeded (section 8.6, step 3): the old row
    /// ended with the note. `mod.rs` starts the new session after this hook
    /// (or, in `error`, keeps the kind `Handoff` for `Retry`).
    pub(super) fn on_handoff_done(&mut self, out: &mut Vec<Effect>) {
        Self::log(out, "the handoff note is written; the new session starts");
    }

    /// `EndSessionWithNote` failed: the old session row stays open with no
    /// note, and no new session starts (section 8.6).
    pub(super) fn on_handoff_end_failed(&mut self, error: StoreError, out: &mut Vec<Effect>) {
        let _ = error;
        Self::log(out, "the handoff note was not written; the session stays");
        if self.state == MemberState::Compacting {
            self.become_idle(out);
        }
    }

    /// The end of a delivery turn, after its inputs are finished (section
    /// 8.2: the threshold; section 11.5: the keep text).
    pub(super) fn on_input_turn_end(&mut self, stop: StopReason, out: &mut Vec<Effect>) {
        let _ = (stop, out);
    }

    /// The keep text of the human for the next turn input (section 11.5).
    pub(super) fn keep_text(&self) -> Option<String> {
        None
    }

    /// A failed `MeasureCompaction` or `ResetSeen`.
    pub(super) fn on_context_effect_failed(&mut self, effect: Effect, out: &mut Vec<Effect>) {
        let _ = effect;
        Self::log(out, "a context effect failed; it is ignored");
    }
}
