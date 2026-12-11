//! The approvals of a member in the state machine (`docs/design-m3.md`,
//! sections 7.2 to 7.5; PRD 4 F6, 11.7).
//!
//! `mod.rs` calls these hooks: [`Machine::on_permission`] for each
//! `PermissionRequest` and `PermissionClosed` event, [`Machine::on_answer`]
//! for `Input::Answer`, [`Machine::on_approval_opened`] for
//! `Input::ApprovalOpened`, [`Machine::on_rules`] for `Input::RulesChanged`,
//! and [`Machine::close_approvals`] at the end of a turn, at an exit, at an
//! error, at `Stop` and at `Shutdown`, before the end of the turn.
//!
//! [`ApprovalPart`] holds the state of this file in the machine: the rules,
//! the open requests and `resume_state`. Its `Debug` prints no tool input.
//!
//! The `permission` rows of the transcript (section 7.5) go out as
//! `Effect::PermissionLog { turn, log }`: one for each request and one for
//! each answer, also for an answer by a rule or by the app.
//! [`Machine::permission_turn`] gives the turn of a request.
//!
//! Wave 0 (#270) gives the stubs: a request gets `Deny` with no reason, and
//! an answer gets `NotImplemented`. Issue #278 writes the rows of section
//! 7.3.

use super::{Effect, Machine, MachineSetup};
use crate::drivers::{Decision, DriverEvent};
use crate::model::{
    ApprovalAnswer, ApprovalId, ApprovalRule, ApprovalState, PermissionBy, PermissionId,
    PermissionLog, TurnId,
};
use crate::store::StoreError;
use crate::supervisor::SupervisorError;

/// The approval state of the machine.
#[derive(Debug, Default)]
pub struct ApprovalPart;

impl ApprovalPart {
    /// The part of a new machine: the rules of the member.
    pub(super) fn new(setup: &MachineSetup) -> Self {
        let _ = &setup.rules;
        Self
    }
}

impl Machine {
    /// A `PermissionRequest` or a `PermissionClosed` of the driver.
    pub(super) fn on_permission(&mut self, event: DriverEvent, out: &mut Vec<Effect>) {
        match event {
            DriverEvent::PermissionRequest(request) => {
                Self::log(
                    out,
                    "a permission request is denied: approvals are not built",
                );
                if let Some(turn) = self.permission_turn() {
                    for decision in [ApprovalState::Open, ApprovalState::Denied] {
                        out.push(Effect::PermissionLog {
                            turn: turn.clone(),
                            log: PermissionLog {
                                approval: None,
                                tool: request.tool.clone(),
                                decision,
                                by: PermissionBy::App,
                            },
                        });
                    }
                }
                out.push(Effect::AnswerPermission {
                    id: request.id,
                    decision: Decision::Deny { reason: None },
                    record: None,
                });
            }
            _ => Self::log(out, "a permission event is ignored"),
        }
    }

    /// The answer of the human to a request.
    pub(super) fn on_answer(
        &mut self,
        approval: ApprovalId,
        answer: ApprovalAnswer,
        out: &mut Vec<Effect>,
    ) {
        let _ = (approval, answer);
        out.push(Effect::Reply(Err(SupervisorError::NotImplemented)));
    }

    /// The result of `OpenApproval`.
    pub(super) fn on_approval_opened(
        &mut self,
        id: PermissionId,
        result: Result<ApprovalId, StoreError>,
        out: &mut Vec<Effect>,
    ) {
        let _ = (id, result);
        Self::log(out, "ApprovalOpened is ignored: approvals are not built");
    }

    /// The rules of the member after a revoke.
    pub(super) fn on_rules(&mut self, rules: Vec<ApprovalRule>, out: &mut Vec<Effect>) {
        let _ = rules;
        Self::log(out, "RulesChanged is ignored: approvals are not built");
    }

    /// Closes each open request of the member: the end of its turn, an exit,
    /// an error, `Stop` or `Shutdown`. Gives `CloseApprovals(None)` when a
    /// request is open, and the state goes back to `resume_state`.
    pub(super) fn close_approvals(&mut self, out: &mut Vec<Effect>) {
        let _ = (&self.approval, out);
    }

    /// The turn of a request: the turn of the CLI that runs, else the turn of
    /// the prompt when it started. `None` when no turn runs.
    pub(super) fn permission_turn(&self) -> Option<TurnId> {
        self.cli_turn
            .clone()
            .or_else(|| self.turn.as_ref().and_then(|turn| turn.id.clone()))
    }

    /// A failed `OpenApproval`, `AnswerPermission`, `CloseApprovals` or
    /// `PermissionLog`.
    pub(super) fn on_approval_effect_failed(&mut self, effect: Effect, out: &mut Vec<Effect>) {
        let _ = effect;
        Self::log(out, "an approval effect failed; it is ignored");
    }
}
