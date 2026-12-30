//! Stop turn in the state machine (`docs/design-m3.md`, section 10.2; PRD
//! F4, decisions 1 and 13).
//!
//! `mod.rs` calls [`Machine::on_stop_turn`] for `Input::StopTurn`, and
//! [`Machine::on_interrupt_failed`] when the actor could not do
//! `Effect::Interrupt` (`TurnRunning` while the `prompt` call holds the
//! driver, `Timeout`, `NoSession`, `Exited`). [`ControlPart`] holds its
//! state: the stop asked.
//!
//! The rows of section 10.2:
//!
//! - `running`: `Interrupt`. The member stays `running` (stop asked) until
//!   the end of the turn.
//! - `needs_approval`: each open request gets `DenyAndStop` first (decision
//!   13), then `Interrupt`. The member stays `needs_approval` (stop asked)
//!   until the end of the turn.
//! - Stop asked: a second Stop turn sends `Interrupt` again. A repeat is
//!   harmless (section 5.1). A failed `Interrupt` keeps the stop asked, and
//!   the human can click Stop turn again.
//! - Each other state (also `starting`, the compaction step and the handoff
//!   request turn): the reply `NotRunning`.
//!
//! The end of the turn ends the stop ([`Machine::close_approvals`] calls
//! [`Machine::end_stop`]). Its deliveries go to `done` by the M1 rule for an
//! interrupted turn. While the stop is asked, a new request of the turn gets
//! `DenyAndStop` (`approval.rs`).
//!
//! #459 (`docs/design-agent-view.md`, section 6.4): the human or the
//! moderator stops a turn (`Input::StopTurn(StopBy)`). The rows are the
//! same for both. Only the deny reason of each open request names who
//! stopped ([`Machine::stop_deny_reason`]), and the `permission` row of such
//! a deny says `app` for a stop of the moderator: the human did not decide
//! it.

use super::approval::{MODERATOR_STOP_REASON, STOP_REASON};
use super::{Effect, Machine, MachineSetup};
use crate::model::{MemberState, PermissionBy, StopBy};
use crate::supervisor::SupervisorError;

/// The text of `SupervisorError::Unsupported` when the driver cannot
/// interrupt a turn (`Capabilities.interrupt`).
pub const STOP_TURN_CAPABILITY: &str = "Stop turn";

/// The Stop turn state of the machine.
#[derive(Debug, Default)]
pub struct ControlPart {
    /// Stop turn came for the running turn, and the turn did not end yet,
    /// with who asked last.
    asked: Option<StopBy>,
    /// Who asked for the last stop. It stays after the end of the turn, so
    /// that a record of a deny that the actor writes again after a failure
    /// keeps its reason.
    last: Option<StopBy>,
}

impl ControlPart {
    pub(super) fn new(setup: &MachineSetup) -> Self {
        let _ = setup;
        Self::default()
    }
}

impl Machine {
    /// `Input::StopTurn`, of the human or of the moderator (#459).
    pub(super) fn on_stop_turn(&mut self, by: StopBy, out: &mut Vec<Effect>) {
        // M4 (`docs/design-m4.md`, section 7.6, row 18): a steer that the
        // CLI holds as its next turn is a turn to stop. The interrupt
        // cancels it (`InputsCancelled`), or stops its turn.
        let turn_runs = self.turn.is_some() || self.cli_turn.is_some() || self.steer.steer_held();
        let stoppable = matches!(
            self.state,
            MemberState::Running | MemberState::NeedsApproval
        ) && turn_runs;
        if !stoppable {
            out.push(Effect::Reply(Err(SupervisorError::NotRunning)));
            return;
        }
        if !self.capabilities.interrupt {
            out.push(Effect::Reply(Err(SupervisorError::Unsupported(
                STOP_TURN_CAPABILITY,
            ))));
            return;
        }
        if self.control.asked.is_some() {
            Self::log(out, "Stop turn again; interrupt again");
        }
        if by == StopBy::Moderator {
            Self::log(out, "the moderator stops the turn");
        }
        self.control.asked = Some(by);
        self.control.last = Some(by);
        if self.state == MemberState::NeedsApproval {
            // Decision 13: the answers end the wait of the CLI and the turn.
            // The interrupt covers a CLI that ignores the stop of an answer.
            self.deny_and_stop_open_requests(out);
        }
        out.push(Effect::Interrupt);
    }

    /// The actor could not do `Effect::Interrupt` (section 10.2). A
    /// `Timeout` does not mean that the CLI did not get it (section 5.1). The
    /// stop stays asked; a later `StopTurn` sends `Interrupt` again.
    pub(super) fn on_interrupt_failed(&mut self, out: &mut Vec<Effect>) {
        Self::log(out, "the interrupt failed");
        if self.control.asked.is_some() {
            Self::log(
                out,
                "the stop stays asked; Stop turn can send the interrupt again",
            );
        }
    }

    /// Stop turn came for the running turn.
    pub(super) fn stop_asked(&self) -> bool {
        self.control.asked.is_some()
    }

    /// The turn ended: the stop ends with it.
    pub(super) fn end_stop(&mut self) {
        self.control.asked = None;
    }

    /// #459 (section 6.4): the reason in the row of a request that a stop
    /// denied (`DenyAndStop`): [`STOP_REASON`] for the human and
    /// [`MODERATOR_STOP_REASON`] for the moderator, by the last stop.
    pub fn stop_deny_reason(&self) -> &'static str {
        match self.control.last {
            Some(StopBy::Moderator) => MODERATOR_STOP_REASON,
            Some(StopBy::Human) | None => STOP_REASON,
        }
    }

    /// #459: who decided an open request that the stop denied, for its
    /// `permission` row: the human, or the app for a stop of the moderator.
    pub(super) fn stop_permission_by(&self) -> PermissionBy {
        match self.control.asked.or(self.control.last) {
            Some(StopBy::Moderator) => PermissionBy::App,
            Some(StopBy::Human) | None => PermissionBy::Human,
        }
    }
}

#[cfg(test)]
mod tests {
    //! The rows of section 10.2. The tests with the actor and the FakeDriver
    //! are in `tests/supervisor_approvals.rs`.

    use super::super::{Input, InputIdSource, step};
    use super::*;
    use crate::drivers::{Capabilities, Decision, DriverEvent, PermissionRequest, StopReason};
    use crate::hub::{TurnBatch, TurnItem};
    use crate::model::{
        ApprovalId, ApprovalState, InputId, MemberKind, MessageKind, PermissionId, Route,
        SessionId, TurnId,
    };
    use crate::store::InputOutcome;

    fn counter() -> InputIdSource {
        let mut n = 0u32;
        Box::new(move || {
            n += 1;
            InputId::from(format!("in-{n}").as_str())
        })
    }

    fn batch() -> TurnBatch {
        TurnBatch {
            room_name: "room".to_owned(),
            recipient_name: "a".to_owned(),
            items: vec![TurnItem {
                seq: 1,
                from_name: "human".to_owned(),
                from_kind: MemberKind::Human,
                kind: MessageKind::Task,
                reply_to: None,
                body: "do it".to_owned(),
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

    /// An idle member with the capability `interrupt` set to `interrupt`.
    fn idle(interrupt: bool) -> Machine {
        let mut setup = MachineSetup::with_session(Some(SessionId::from("s0")));
        setup.capabilities = Capabilities {
            interrupt,
            permission_requests: true,
            ..Capabilities::default()
        };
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
        assert_eq!(m.state(), MemberState::Idle);
        m
    }

    /// A member that runs the delivery turn `t1` of the input `in-1`.
    fn running(interrupt: bool) -> Machine {
        let mut m = idle(interrupt);
        step(&mut m, Input::Claimed(InputId::from("in-1"), Some(batch())));
        step(
            &mut m,
            Input::Prompted(InputId::from("in-1"), Ok(TurnId::from("t1"))),
        );
        step(
            &mut m,
            Input::Driver(DriverEvent::TurnStarted {
                turn_id: TurnId::from("t1"),
            }),
        );
        assert_eq!(m.state(), MemberState::Running);
        m
    }

    fn request(id: &str) -> Input {
        Input::Driver(DriverEvent::PermissionRequest(Box::new(
            PermissionRequest {
                id: PermissionId::from(id),
                tool: "Bash".to_owned(),
                input: serde_json::json!({}),
                key: id.to_owned(),
                note: None,
                shell: None,
            },
        )))
    }

    fn interrupted() -> Input {
        Input::Driver(DriverEvent::TurnCompleted {
            turn_id: TurnId::from("t1"),
            stop: StopReason::Interrupted,
            inputs: vec![InputId::from("in-1")],
        })
    }

    #[test]
    fn row_running_stop_turn_gives_interrupt() {
        let mut m = running(true);
        assert_eq!(
            main(step(&mut m, Input::StopTurn(StopBy::Human))),
            vec![Effect::Interrupt]
        );
        assert_eq!(m.state(), MemberState::Running);
        assert!(m.stop_asked());
    }

    #[test]
    fn row_needs_approval_stop_turn_denies_and_stops_each_request_before_the_interrupt() {
        let mut m = running(true);
        step(&mut m, request("p1"));
        step(&mut m, request("p2"));
        step(
            &mut m,
            Input::ApprovalOpened(PermissionId::from("p1"), Ok(ApprovalId::from("a1"))),
        );
        // `p2` has no row yet: its answer has no record.
        let effects = main(step(&mut m, Input::StopTurn(StopBy::Human)));
        assert_eq!(
            effects,
            vec![
                Effect::AnswerPermission {
                    id: PermissionId::from("p1"),
                    decision: Decision::DenyAndStop,
                    record: Some((ApprovalId::from("a1"), ApprovalState::Denied, None)),
                },
                Effect::AnswerPermission {
                    id: PermissionId::from("p2"),
                    decision: Decision::DenyAndStop,
                    record: None,
                },
                Effect::Interrupt,
            ]
        );
        assert_eq!(m.state(), MemberState::NeedsApproval);
        // The row of `p2` comes later: it closes.
        let effects = main(step(
            &mut m,
            Input::ApprovalOpened(PermissionId::from("p2"), Ok(ApprovalId::from("a2"))),
        ));
        assert_eq!(
            effects,
            vec![Effect::CloseApprovals(Some(PermissionId::from("p2")))]
        );
        // A new request of the turn is denied and stopped at once.
        let effects = main(step(&mut m, request("p3")));
        assert_eq!(
            effects,
            vec![Effect::AnswerPermission {
                id: PermissionId::from("p3"),
                decision: Decision::DenyAndStop,
                record: None,
            }]
        );
    }

    #[test]
    fn row_stop_asked_turn_completed_gives_idle_done_and_closes_what_is_open() {
        for stop in [StopReason::Interrupted, StopReason::Completed] {
            let mut m = running(true);
            step(&mut m, request("p1"));
            step(&mut m, Input::StopTurn(StopBy::Human));
            let effects = main(step(
                &mut m,
                Input::Driver(DriverEvent::TurnCompleted {
                    turn_id: TurnId::from("t1"),
                    stop,
                    inputs: vec![InputId::from("in-1")],
                }),
            ));
            assert_eq!(effects[0], Effect::CloseApprovals(None), "{effects:?}");
            assert!(effects.contains(&Effect::EndTurn {
                turn: TurnId::from("t1"),
                stop,
            }));
            assert!(effects.contains(&Effect::FinishInputs {
                inputs: vec![InputId::from("in-1")],
                turn: Some(TurnId::from("t1")),
                outcome: InputOutcome::Done,
            }));
            assert_eq!(m.state(), MemberState::Idle);
            assert!(!m.stop_asked());
        }
    }

    #[test]
    fn row_stop_asked_stop_turn_again_sends_interrupt_again() {
        for approval in [false, true] {
            let mut m = running(true);
            if approval {
                step(&mut m, request("p1"));
            }
            step(&mut m, Input::StopTurn(StopBy::Human));
            let effects = main(step(&mut m, Input::StopTurn(StopBy::Human)));
            assert_eq!(effects, vec![Effect::Interrupt]);
            assert!(m.stop_asked());
        }
    }

    #[test]
    fn row_stop_asked_a_failed_interrupt_keeps_the_stop() {
        let mut m = running(true);
        step(&mut m, Input::StopTurn(StopBy::Human));
        let effects = main(step(&mut m, Input::EffectFailed(Effect::Interrupt)));
        assert!(effects.is_empty(), "{effects:?}");
        assert!(m.stop_asked());
        assert_eq!(m.state(), MemberState::Running);
        assert_eq!(
            main(step(&mut m, Input::StopTurn(StopBy::Human))),
            vec![Effect::Interrupt]
        );
        step(&mut m, interrupted());
        assert_eq!(m.state(), MemberState::Idle);
    }

    #[test]
    fn row_other_states_reply_not_running() {
        let mut m = idle(true);
        assert_eq!(
            main(step(&mut m, Input::StopTurn(StopBy::Human))),
            vec![Effect::Reply(Err(SupervisorError::NotRunning))]
        );
        // A prompt that is not answered yet is `running` with no turn ID:
        // the interrupt fails at the actor with `TurnRunning`.
        step(&mut m, Input::Claimed(InputId::from("in-1"), Some(batch())));
        assert_eq!(
            main(step(&mut m, Input::StopTurn(StopBy::Human))),
            vec![Effect::Interrupt]
        );
        // The compaction step and the handoff turn are not stoppable.
        let mut m = running(true);
        m.state = MemberState::Compacting;
        assert_eq!(
            main(step(&mut m, Input::StopTurn(StopBy::Human))),
            vec![Effect::Reply(Err(SupervisorError::NotRunning))]
        );
        // `starting`: an automatic restart.
        let mut m = running(true);
        step(&mut m, Input::Driver(DriverEvent::Exited { code: Some(1) }));
        assert_eq!(m.state(), MemberState::Starting);
        assert_eq!(
            main(step(&mut m, Input::StopTurn(StopBy::Human))),
            vec![Effect::Reply(Err(SupervisorError::NotRunning))]
        );
    }

    /// #459 (`docs/design-agent-view.md`, section 6.4): the `permission`
    /// rows of the denies of a stop, with who decided them.
    fn deny_logs(effects: &[Effect]) -> Vec<(Option<ApprovalId>, PermissionBy)> {
        effects
            .iter()
            .filter_map(|effect| match effect {
                Effect::PermissionLog { log, .. } if log.decision == ApprovalState::Denied => {
                    Some((log.approval.clone(), log.by))
                }
                _ => None,
            })
            .collect()
    }

    /// #459 (section 6.4): a stop of the moderator has the rows of a stop of
    /// the human in `running` and in `needs_approval`. The deny reason of
    /// each open request names the moderator, and its `permission` row says
    /// `app`: the human did not decide it. The deliveries go to `done`.
    #[test]
    fn a_stop_of_the_moderator_has_the_rows_of_a_stop_with_its_own_reason() {
        // `running`.
        let mut m = running(true);
        assert_eq!(
            main(step(&mut m, Input::StopTurn(StopBy::Moderator))),
            vec![Effect::Interrupt]
        );
        assert!(m.stop_asked());
        assert_eq!(m.stop_deny_reason(), MODERATOR_STOP_REASON);
        let effects = main(step(&mut m, interrupted()));
        assert!(effects.contains(&Effect::FinishInputs {
            inputs: vec![InputId::from("in-1")],
            turn: Some(TurnId::from("t1")),
            outcome: InputOutcome::Done,
        }));
        assert_eq!(m.state(), MemberState::Idle);
        // The reason stays after the end of the turn, for a record that the
        // actor writes again.
        assert_eq!(m.stop_deny_reason(), MODERATOR_STOP_REASON);

        // `needs_approval`.
        let mut m = running(true);
        assert_eq!(m.stop_deny_reason(), STOP_REASON);
        step(&mut m, request("p1"));
        step(
            &mut m,
            Input::ApprovalOpened(PermissionId::from("p1"), Ok(ApprovalId::from("a1"))),
        );
        let effects = step(&mut m, Input::StopTurn(StopBy::Moderator));
        assert_eq!(
            main(effects.clone()),
            vec![
                Effect::AnswerPermission {
                    id: PermissionId::from("p1"),
                    decision: Decision::DenyAndStop,
                    record: Some((ApprovalId::from("a1"), ApprovalState::Denied, None)),
                },
                Effect::Interrupt,
            ]
        );
        assert_eq!(
            deny_logs(&effects),
            vec![(Some(ApprovalId::from("a1")), PermissionBy::App)]
        );
        assert_eq!(m.stop_deny_reason(), MODERATOR_STOP_REASON);
        let effects = main(step(&mut m, interrupted()));
        assert!(effects.contains(&Effect::FinishInputs {
            inputs: vec![InputId::from("in-1")],
            turn: Some(TurnId::from("t1")),
            outcome: InputOutcome::Done,
        }));

        // A stop of the human keeps its reason and its `human` row.
        let mut m = running(true);
        step(&mut m, request("p1"));
        step(
            &mut m,
            Input::ApprovalOpened(PermissionId::from("p1"), Ok(ApprovalId::from("a1"))),
        );
        let effects = step(&mut m, Input::StopTurn(StopBy::Human));
        assert_eq!(
            deny_logs(&effects),
            vec![(Some(ApprovalId::from("a1")), PermissionBy::Human)]
        );
        assert_eq!(m.stop_deny_reason(), STOP_REASON);
        assert_eq!(STOP_REASON, "stopped by the human");
        assert_eq!(MODERATOR_STOP_REASON, "stopped by the moderator");
    }

    /// #459 (sections 6.4 and 6.5): a stop of the moderator in each other
    /// state does nothing but the reply `NotRunning`: `idle`, `starting`, a
    /// compaction step, a handoff turn and `held`.
    #[test]
    fn a_stop_of_the_moderator_in_another_state_does_nothing() {
        let not_running = vec![Effect::Reply(Err(SupervisorError::NotRunning))];
        let mut m = idle(true);
        assert_eq!(
            main(step(&mut m, Input::StopTurn(StopBy::Moderator))),
            not_running
        );
        let mut m = running(true);
        m.state = MemberState::Compacting;
        assert_eq!(
            main(step(&mut m, Input::StopTurn(StopBy::Moderator))),
            not_running
        );
        let mut m = idle(true);
        m.state = MemberState::Held;
        assert_eq!(
            main(step(&mut m, Input::StopTurn(StopBy::Moderator))),
            not_running
        );
        let mut m = running(true);
        step(&mut m, Input::Driver(DriverEvent::Exited { code: Some(1) }));
        assert_eq!(
            main(step(&mut m, Input::StopTurn(StopBy::Moderator))),
            not_running
        );
        // No stop is asked, so a later request of a turn is not denied by
        // a stop.
        assert!(!m.stop_asked());
    }

    #[test]
    fn with_the_capability_off_stop_turn_is_unsupported() {
        let mut m = running(false);
        assert_eq!(
            main(step(&mut m, Input::StopTurn(StopBy::Human))),
            vec![Effect::Reply(Err(SupervisorError::Unsupported(
                STOP_TURN_CAPABILITY
            )))]
        );
        assert!(!m.stop_asked());
        // Also in `needs_approval`: no answer goes to the driver.
        step(&mut m, request("p1"));
        assert_eq!(
            main(step(&mut m, Input::StopTurn(StopBy::Human))),
            vec![Effect::Reply(Err(SupervisorError::Unsupported(
                STOP_TURN_CAPABILITY
            )))]
        );
        assert_eq!(m.state(), MemberState::NeedsApproval);
    }

    #[test]
    fn a_turn_of_the_cli_can_be_stopped() {
        let mut m = idle(true);
        step(
            &mut m,
            Input::Driver(DriverEvent::TurnStarted {
                turn_id: TurnId::from("c1"),
            }),
        );
        assert_eq!(m.state(), MemberState::Running);
        assert_eq!(
            main(step(&mut m, Input::StopTurn(StopBy::Human))),
            vec![Effect::Interrupt]
        );
        step(
            &mut m,
            Input::Driver(DriverEvent::TurnCompleted {
                turn_id: TurnId::from("c1"),
                stop: StopReason::Interrupted,
                inputs: Vec::new(),
            }),
        );
        assert_eq!(m.state(), MemberState::Idle);
        assert!(!m.stop_asked());
    }

    /// Section 10.2 (review round 1 of PR #297): after Stop turn, a turn
    /// that ends `Failed` finishes its delivery as done, with no attempt.
    #[test]
    fn a_stopped_turn_that_fails_finishes_its_delivery_as_done() {
        let mut m = running(true);
        step(&mut m, Input::StopTurn(StopBy::Human));
        let effects = main(step(
            &mut m,
            Input::Driver(DriverEvent::TurnCompleted {
                turn_id: TurnId::from("t1"),
                stop: StopReason::Failed,
                inputs: vec![InputId::from("in-1")],
            }),
        ));
        assert!(effects.contains(&Effect::EndTurn {
            turn: TurnId::from("t1"),
            stop: StopReason::Failed,
        }));
        assert!(
            effects.contains(&Effect::FinishInputs {
                inputs: vec![InputId::from("in-1")],
                turn: Some(TurnId::from("t1")),
                outcome: InputOutcome::Done,
            }),
            "{effects:?}"
        );
        assert_eq!(m.state(), MemberState::Idle);
        // With no stop, a failed turn counts an attempt (M1).
        let mut m = running(true);
        let effects = main(step(
            &mut m,
            Input::Driver(DriverEvent::TurnCompleted {
                turn_id: TurnId::from("t1"),
                stop: StopReason::Failed,
                inputs: vec![InputId::from("in-1")],
            }),
        ));
        assert!(effects.contains(&Effect::FinishInputs {
            inputs: vec![InputId::from("in-1")],
            turn: Some(TurnId::from("t1")),
            outcome: InputOutcome::Retry {
                count_attempt: true
            },
        }));
    }

    /// Review round 1 of PR #297, P1-1: a turn that the CLI started while
    /// the prompt waited (issue #195) ends, then the prompt returns
    /// `TurnRunning`. The stop and the requests of that turn end with it.
    #[test]
    fn the_turn_paths_of_issue_195_end_the_stop_and_the_requests() {
        // 0: Stop turn before the turn of the CLI begins. 1: a request in
        // that turn, then Stop turn. 2: Stop turn after that turn ended,
        // while the prompt still waits (review round 2 of PR #297).
        for case in 0..3 {
            let stop_first = case == 0;
            let mut m = idle(true);
            step(&mut m, Input::Claimed(InputId::from("in-1"), Some(batch())));
            if stop_first {
                step(&mut m, Input::StopTurn(StopBy::Human));
            }
            step(
                &mut m,
                Input::Driver(DriverEvent::TurnStarted {
                    turn_id: TurnId::from("c1"),
                }),
            );
            if case == 1 {
                step(&mut m, request("p1"));
                assert_eq!(m.state(), MemberState::NeedsApproval);
                step(&mut m, Input::StopTurn(StopBy::Human));
            }
            let effects = main(step(
                &mut m,
                Input::Driver(DriverEvent::TurnCompleted {
                    turn_id: TurnId::from("c1"),
                    stop: StopReason::Completed,
                    inputs: Vec::new(),
                }),
            ));
            // The tentative turn ended: its stop and its requests end.
            assert!(!m.stop_asked());
            if case == 1 {
                assert_eq!(effects[0], Effect::CloseApprovals(None), "{effects:?}");
            }
            assert_eq!(m.state(), MemberState::Running);
            if case == 2 {
                // Only `return_refused_input` can end this stop.
                assert_eq!(
                    main(step(&mut m, Input::StopTurn(StopBy::Human))),
                    vec![Effect::Interrupt]
                );
                assert!(m.stop_asked());
            }
            step(
                &mut m,
                Input::Prompted(
                    InputId::from("in-1"),
                    Err(crate::drivers::DriverError::TurnRunning),
                ),
            );
            assert_eq!(m.state(), MemberState::Idle);
            assert!(!m.stop_asked());
            // The next turn gets no stop of the human.
            step(&mut m, Input::Claimed(InputId::from("in-2"), Some(batch())));
            step(
                &mut m,
                Input::Prompted(InputId::from("in-2"), Ok(TurnId::from("t2"))),
            );
            step(
                &mut m,
                Input::Driver(DriverEvent::TurnStarted {
                    turn_id: TurnId::from("t2"),
                }),
            );
            let effects = main(step(&mut m, request("p2")));
            assert!(matches!(effects[0], Effect::OpenApproval(_)), "{effects:?}");
        }
    }
}
