//! Start fresh and Edit in the state machine (`docs/design-m3.md`, sections
//! 9.4 and 10.1; PRD 8.6, 11.6).
//!
//! `mod.rs` calls [`Machine::on_start_fresh`] for `Input::StartFresh`,
//! [`Machine::on_edited`] for `Input::Edited`, [`Machine::due_apply_step`]
//! at each step to `idle` (before `due_context_step` and the claim), and
//! [`Machine::on_applied`] for the result of `Apply`
//! ([`Machine::on_applied_in_error`] while the member is in `error`). The sequences of
//! section 6.4 are in `mod.rs`: `start_fresh_session`, `reload` and
//! `issue_apply`. [`SessionPart`] holds the state of this file (the values
//! of the process, a pending Edit).
//!
//! Wave 0 (#270) gives the stubs: Start fresh gets `NotImplemented`, and an
//! Edit only keeps the new settings. Issue #280 writes the rows.

use super::{Effect, Machine, MachineSetup};
use crate::drivers::DriverResult;
use crate::model::AgentSettings;
use crate::supervisor::SupervisorError;

/// The session state of the machine.
#[derive(Debug, Default)]
pub struct SessionPart;

impl SessionPart {
    pub(super) fn new(setup: &MachineSetup) -> Self {
        let _ = setup;
        Self
    }
}

impl Machine {
    /// `Input::StartFresh` (section 9.4).
    pub(super) fn on_start_fresh(&mut self, out: &mut Vec<Effect>) {
        out.push(Effect::Reply(Err(SupervisorError::NotImplemented)));
    }

    /// `Input::Edited` (section 10.1): the settings of the row.
    pub(super) fn on_edited(&mut self, settings: AgentSettings, out: &mut Vec<Effect>) {
        self.settings = settings;
        Self::log(out, "the settings changed; they apply at the next start");
    }

    /// A pending Edit of the model, the effort or the preset at the step to
    /// `idle`. Returns `true` when it started a step.
    pub(super) fn due_apply_step(&mut self, out: &mut Vec<Effect>) -> bool {
        let _ = (&self.session, out);
        false
    }

    /// The result of `Apply`. `mod.rs` took the call.
    pub(super) fn on_applied(&mut self, result: DriverResult<()>, out: &mut Vec<Effect>) {
        let _ = result;
        Self::log(out, "Applied is ignored: Edit is not built");
    }

    /// The result of `Apply` while the member is in `error`. `mod.rs` took
    /// the call; the member stays in `error`.
    pub(super) fn on_applied_in_error(&mut self, result: DriverResult<()>, out: &mut Vec<Effect>) {
        let _ = result;
        Self::log(out, "Applied after the member error");
    }
}
