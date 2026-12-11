//! Stop turn in the state machine (`docs/design-m3.md`, section 10.2; PRD
//! F4).
//!
//! `mod.rs` calls [`Machine::on_stop_turn`] for `Input::StopTurn`. The hook
//! gives `Effect::Interrupt` (and, in `needs_approval`, the deny-and-stop
//! answers first), or the reply `NotRunning`. [`ControlPart`] holds its state
//! (the stop asked).
//!
//! Wave 0 (#270) gives the stub: the reply `NotImplemented`. Issue #278
//! writes the rows of section 10.2.

use super::{Effect, Machine, MachineSetup};
use crate::supervisor::SupervisorError;

/// The Stop turn state of the machine.
#[derive(Debug, Default)]
pub struct ControlPart;

impl ControlPart {
    pub(super) fn new(setup: &MachineSetup) -> Self {
        let _ = setup;
        Self
    }
}

impl Machine {
    /// `Input::StopTurn`.
    pub(super) fn on_stop_turn(&mut self, out: &mut Vec<Effect>) {
        let _ = &self.control;
        out.push(Effect::Reply(Err(SupervisorError::NotImplemented)));
    }
}
