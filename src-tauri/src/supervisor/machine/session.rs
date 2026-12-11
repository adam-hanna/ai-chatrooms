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
//! of the process, the reload that is due).
//!
//! The rows of section 10.1:
//!
//! - **Edit.** `Edited(settings)` keeps the new settings. The policy and the
//!   threshold apply at once (`context.rs` reads them). The role and the
//!   prompt go to the agent in the `[you]` block of the hub. In `error` and
//!   `stopped` an Edit changes only the settings: the next start reads the
//!   member row, so the next process has them.
//! - **The apply step.** At the next step to `idle` (also `held`) with no
//!   claim open, the model, the effort or the preset that differ from the
//!   values of the process go to the driver: `Apply` with only the changed
//!   parts. No claim occurs while the call is pending, so no turn starts
//!   with the old values.
//! - **`Applied(Ok)`**: the process has the new values. The claim follows.
//! - **`Applied(Err(RestartNeeded))` or `Err(Unsupported)`**: the reload
//!   (`DropDriver`, then the M1 `Resume` of the open session with the new
//!   `LaunchConfig`; `starting`, then `idle`). The reload is due at the end
//!   of the step (`advance` calls [`Machine::due_apply_step`]): an exit of
//!   the process that the call saw takes effect first, and its restart
//!   already reads the new settings. A reload in a rate-limited hold keeps
//!   the hold, as the restart of issue #248 does.
//! - **Other errors**: the M1 rows of a failed driver call. A login error
//!   gives `error` (`LoginNeeded`), an exit or `TurnRunning` gives the
//!   automatic restart, each other error gives `error` (`Other`).
//! - **Start fresh** (section 9.4): only in `error` with no call pending
//!   (else `NotRunning`). The effects `EndSession`, `DropDriver`, `Start`,
//!   the first turn `StartFresh`, and `RoomEvent(Restarted { StartFresh })`.
//!
//! The machine does not see each launch of a process: a restart after an
//! exit, a Retry, or a start whose launch read the member row after the
//! Edit. Such a process already has the new values, and the apply step
//! then sends them one more time. That is harmless: the same model, the
//! same effort and the same preset. At worst a change to or from Full
//! auto on a CLI that needs a restart resumes the session one more time.

use super::{Effect, Machine, MachineSetup};
use crate::drivers::{DriverError, DriverResult};
use crate::model::{
    AgentSettings, Effort, HoldReason, MemberErrorKind, MemberId, MemberState, PermissionPreset,
    RestartReason, RoomEventKind,
};
use crate::supervisor::SupervisorError;

/// The settings that a process gets at its launch and that `Apply` can
/// change.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ProcessValues {
    model: Option<String>,
    effort: Option<Effort>,
    preset: PermissionPreset,
}

impl ProcessValues {
    fn of(settings: &AgentSettings) -> Self {
        Self {
            model: settings.model.clone(),
            effort: settings.effort,
            preset: settings.permission_preset,
        }
    }
}

/// The session state of the machine. `Debug` prints no model name.
#[derive(Default)]
pub struct SessionPart {
    /// The values that the current process has, as far as the machine
    /// knows. `None` before the first `Begin`.
    process: Option<ProcessValues>,
    /// The values of the `Apply` call that is pending.
    applying: Option<ProcessValues>,
    /// `Apply` gave `RestartNeeded` or `Unsupported`: the reload is due.
    reload_due: bool,
}

impl std::fmt::Debug for SessionPart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionPart")
            .field("applying", &self.applying.is_some())
            .field("reload_due", &self.reload_due)
            .finish_non_exhaustive()
    }
}

impl SessionPart {
    pub(super) fn new(setup: &MachineSetup) -> Self {
        Self {
            process: Some(ProcessValues::of(&setup.settings)),
            applying: None,
            reload_due: false,
        }
    }
}

impl Machine {
    /// `Input::StartFresh` (section 9.4). Only in `error`, when no driver
    /// call is pending; else `NotRunning`.
    pub(super) fn on_start_fresh(&mut self, out: &mut Vec<Effect>) {
        if self.state != MemberState::Error || self.call.is_some() {
            Self::log(
                out,
                format!(
                    "Start fresh in the state {} is refused",
                    self.state.as_str()
                ),
            );
            out.push(Effect::Reply(Err(SupervisorError::NotRunning)));
            return;
        }
        // The new process reads the member row.
        self.session.process = Some(ProcessValues::of(&self.settings));
        self.session.applying = None;
        self.session.reload_due = false;
        self.retry_pending = false;
        // As a Retry in `error`: the count of rate limits starts again.
        self.rate_limits = 0;
        Self::log(out, "Start fresh: a new session");
        self.start_fresh_session(out);
        // The actor writes the ID of its member into the event.
        out.push(Effect::RoomEvent(RoomEventKind::Restarted {
            member: MemberId::from(""),
            reason: RestartReason::StartFresh,
            trigger: None,
        }));
    }

    /// `Input::Edited` (section 10.1): the settings of the row.
    pub(super) fn on_edited(&mut self, settings: AgentSettings, out: &mut Vec<Effect>) {
        self.settings = settings;
        if matches!(self.state, MemberState::Error | MemberState::Stopped) {
            // The next start reads the member row: no driver call.
            self.session.process = Some(ProcessValues::of(&self.settings));
            self.session.reload_due = false;
            Self::log(out, "the settings changed; they apply at the next start");
        } else {
            Self::log(out, "the settings changed; they apply before the next turn");
        }
    }

    /// A pending Edit of the model, the effort or the preset at the step to
    /// `idle` (also `held`). `advance` calls it only when no call is pending
    /// and no claim is open. Returns `true` when it started a step.
    pub(super) fn due_apply_step(&mut self, out: &mut Vec<Effect>) -> bool {
        if !matches!(self.state, MemberState::Idle | MemberState::Held) || self.call.is_some() {
            return false;
        }
        if std::mem::take(&mut self.session.reload_due) {
            Self::log(out, "the new settings need a new process; reload");
            self.keep_rate_hold_for_reload();
            self.reload(out);
            return true;
        }
        let target = ProcessValues::of(&self.settings);
        let Some(process) = self.session.process.as_ref() else {
            self.session.process = Some(target);
            return false;
        };
        if *process == target {
            return false;
        }
        let model_changed = process.model != target.model;
        let effort_changed = process.effort != target.effort;
        let model = model_changed.then(|| target.model.clone());
        let effort = effort_changed.then_some(target.effort);
        let preset = (process.preset != target.preset).then_some(target.preset);
        Self::log(out, "apply the edited settings before the next turn");
        self.session.applying = Some(target);
        self.issue_apply(model, effort, preset, out);
        true
    }

    /// The result of `Apply`. `mod.rs` took the call.
    pub(super) fn on_applied(&mut self, result: DriverResult<()>, out: &mut Vec<Effect>) {
        let applying = self.session.applying.take();
        if self.state == MemberState::Stopped {
            Self::log(out, "Applied after the stop is ignored");
            return;
        }
        match result {
            Ok(()) => {
                Self::log(out, "the edited settings are applied");
                self.session.process = applying;
            }
            Err(DriverError::RestartNeeded(_) | DriverError::Unsupported(_)) => {
                // `advance` reloads at the end of this step. The new
                // process reads the member row.
                Self::log(out, "the edited settings need a new process");
                self.session.process = Some(ProcessValues::of(&self.settings));
                self.session.reload_due = true;
            }
            Err(error) => {
                // Each path below starts a new process or goes to `error`:
                // the next process reads the member row.
                self.session.process = Some(ProcessValues::of(&self.settings));
                match error {
                    DriverError::LoginNeeded(_) => {
                        self.enter_error(
                            MemberErrorKind::LoginNeeded,
                            error.to_string(),
                            false,
                            out,
                        );
                    }
                    DriverError::Exited { code } => self.on_exit(code, out),
                    DriverError::TurnRunning => self.on_turn_running(out),
                    _ => self.enter_error(
                        MemberErrorKind::Other,
                        format!("the edited settings cannot be applied: {error}"),
                        false,
                        out,
                    ),
                }
            }
        }
    }

    /// The result of `Apply` while the member is in `error`. `mod.rs` took
    /// the call; the member stays in `error`. The next start reads the
    /// member row.
    pub(super) fn on_applied_in_error(&mut self, result: DriverResult<()>, out: &mut Vec<Effect>) {
        let _ = result;
        self.session.applying = None;
        self.session.reload_due = false;
        self.session.process = Some(ProcessValues::of(&self.settings));
        Self::log(out, "Applied after the member error");
    }

    /// A reload in a rate-limited hold keeps the hold: the member goes back
    /// to `held` when the reload is complete, and waits for the `Timer` of
    /// the hold (as the restart of issue #248). A hold whose `Timer` or
    /// Retry already came is over.
    fn keep_rate_hold_for_reload(&mut self) {
        if self.state == MemberState::Held
            && self.claim.is_none()
            && !self.want_claim
            && let Some(hold) = self
                .hold
                .filter(|hold| hold.reason == HoldReason::RateLimited)
        {
            self.kept_rate_hold = Some(hold);
        }
    }
}

#[cfg(test)]
mod tests {
    //! The rows of sections 9.4 and 10.1. The tests with the actor and the
    //! FakeDriver are in `tests/supervisor_sessions.rs`.

    use super::super::{Input, InputIdSource, step};
    use super::*;
    use crate::drivers::{DriverEvent, StopReason};
    use crate::hub::{TurnBatch, TurnItem};
    use crate::model::{
        ContextPolicy, FirstTurnKind, Hold, InputId, MemberKind, MessageKind, Route, SessionId,
        TurnId,
    };
    use crate::store::InputOutcome;

    fn counter() -> InputIdSource {
        let mut n = 0u32;
        Box::new(move || {
            n += 1;
            InputId::from(format!("in-{n}").as_str())
        })
    }

    fn input(n: u32) -> InputId {
        InputId::from(format!("in-{n}").as_str())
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

    /// The effects with no `Log` and no `SetStatus`.
    fn main(effects: Vec<Effect>) -> Vec<Effect> {
        effects
            .into_iter()
            .filter(|effect| !matches!(effect, Effect::Log(_) | Effect::SetStatus(_)))
            .collect()
    }

    fn settings() -> AgentSettings {
        AgentSettings {
            model: Some("model-a".to_owned()),
            effort: Some(Effort::Low),
            permission_preset: PermissionPreset::EditWorktree,
            ..AgentSettings::default()
        }
    }

    fn ready() -> Input {
        Input::Driver(DriverEvent::SessionReady {
            session_id: SessionId::from("s0"),
            route: Route::Subscription,
        })
    }

    /// A member on the open session `s0` whose claim `in-1` is open.
    fn claiming() -> Machine {
        let mut setup = MachineSetup::with_session(Some(SessionId::from("s0")));
        setup.settings = settings();
        let mut m = Machine::with_setup(setup, counter());
        step(&mut m, Input::Begin);
        step(&mut m, Input::Resumed(Ok(())));
        let effects = step(&mut m, ready());
        assert!(effects.contains(&Effect::Claim(input(1))));
        m
    }

    /// An idle member with no claim open: the claim `in-1` got no batch.
    fn idle() -> Machine {
        let mut m = claiming();
        let effects = main(step(&mut m, Input::Claimed(input(1), None)));
        assert!(effects.is_empty(), "{effects:?}");
        assert_eq!(m.state(), MemberState::Idle);
        m
    }

    /// A member that runs the delivery turn `t2` of the input `in-2`.
    fn running() -> Machine {
        let mut m = idle();
        step(&mut m, Input::Wake);
        step(&mut m, Input::Claimed(input(2), Some(batch())));
        step(&mut m, Input::Prompted(input(2), Ok(TurnId::from("t2"))));
        step(
            &mut m,
            Input::Driver(DriverEvent::TurnStarted {
                turn_id: TurnId::from("t2"),
            }),
        );
        assert_eq!(m.state(), MemberState::Running);
        m
    }

    fn complete(m: &mut Machine, turn: &str, n: u32) -> Vec<Effect> {
        main(step(
            m,
            Input::Driver(DriverEvent::TurnCompleted {
                turn_id: TurnId::from(turn),
                stop: StopReason::Completed,
                inputs: vec![input(n)],
            }),
        ))
    }

    /// A member in `error` with no call pending.
    fn in_error() -> Machine {
        // A login error of `prompt` gives `error` at once.
        let mut m = idle();
        step(&mut m, Input::Wake);
        step(&mut m, Input::Claimed(input(2), Some(batch())));
        step(
            &mut m,
            Input::Prompted(input(2), Err(DriverError::LoginNeeded("x".into()))),
        );
        assert_eq!(m.state(), MemberState::Error);
        m
    }

    fn edited(change: impl FnOnce(&mut AgentSettings)) -> AgentSettings {
        let mut new = settings();
        change(&mut new);
        new
    }

    // ---- Edit (section 10.1) ----

    #[test]
    fn an_edit_in_idle_applies_only_the_changed_parts_before_the_claim() {
        let mut m = idle();
        let new = edited(|s| s.model = Some("model-b".to_owned()));
        let effects = main(step(&mut m, Input::Edited(new)));
        assert_eq!(
            effects,
            vec![Effect::Apply {
                model: Some(Some("model-b".to_owned())),
                effort: None,
                preset: None,
            }]
        );
        // A wake while the call is pending gives no claim.
        assert!(main(step(&mut m, Input::Wake)).is_empty());
        // `Applied(Ok)`: the claim follows, and no second Apply.
        let effects = main(step(&mut m, Input::Applied(Ok(()))));
        assert_eq!(effects, vec![Effect::Claim(input(2))]);
        assert_eq!(m.state(), MemberState::Idle);
    }

    #[test]
    fn an_edit_of_the_effort_and_the_preset_sends_both_parts() {
        let mut m = idle();
        let new = edited(|s| {
            s.effort = None;
            s.permission_preset = PermissionPreset::FullAuto;
        });
        assert_eq!(
            main(step(&mut m, Input::Edited(new))),
            vec![Effect::Apply {
                model: None,
                effort: Some(None),
                preset: Some(PermissionPreset::FullAuto),
            }]
        );
    }

    #[test]
    fn the_model_to_the_default_is_some_none() {
        let mut m = idle();
        let new = edited(|s| s.model = None);
        assert_eq!(
            main(step(&mut m, Input::Edited(new))),
            vec![Effect::Apply {
                model: Some(None),
                effort: None,
                preset: None,
            }]
        );
    }

    #[test]
    fn an_edit_of_the_role_the_prompt_or_the_policy_needs_no_driver_call() {
        let mut m = idle();
        let new = edited(|s| {
            s.role = "reviewer".to_owned();
            s.prompt = "Review.".to_owned();
            s.context_policy = ContextPolicy::Restart;
            s.compact_threshold = 60;
        });
        assert!(main(step(&mut m, Input::Edited(new))).is_empty());
        assert_eq!(m.settings.context_policy, ContextPolicy::Restart);
        assert_eq!(m.settings.compact_threshold, 60);
    }

    #[test]
    fn an_edit_during_a_turn_applies_at_the_end_of_the_turn_before_the_claim() {
        let mut m = running();
        let new = edited(|s| s.model = Some("model-b".to_owned()));
        assert!(main(step(&mut m, Input::Edited(new))).is_empty());
        let effects = complete(&mut m, "t2", 2);
        assert!(effects.contains(&Effect::FinishInputs {
            inputs: vec![input(2)],
            turn: Some(TurnId::from("t2")),
            outcome: InputOutcome::Done,
        }));
        assert_eq!(
            effects.last(),
            Some(&Effect::Apply {
                model: Some(Some("model-b".to_owned())),
                effort: None,
                preset: None,
            })
        );
        assert!(!effects.iter().any(|e| matches!(e, Effect::Claim(_))));
        assert_eq!(
            main(step(&mut m, Input::Applied(Ok(())))),
            vec![Effect::Claim(input(3))]
        );
    }

    #[test]
    fn an_edit_while_a_claim_is_open_waits_for_the_answer() {
        let mut m = claiming();
        let new = edited(|s| s.model = Some("model-b".to_owned()));
        assert!(main(step(&mut m, Input::Edited(new))).is_empty());
        // The hub had no batch: the apply step runs now.
        assert_eq!(
            main(step(&mut m, Input::Claimed(input(1), None))),
            vec![Effect::Apply {
                model: Some(Some("model-b".to_owned())),
                effort: None,
                preset: None,
            }]
        );
    }

    #[test]
    fn two_edits_during_the_call_apply_the_last_values_next() {
        let mut m = idle();
        step(
            &mut m,
            Input::Edited(edited(|s| s.model = Some("model-b".to_owned()))),
        );
        // A second Edit while `Apply` is pending: no second call now.
        assert!(
            main(step(
                &mut m,
                Input::Edited(edited(|s| s.model = Some("model-c".to_owned())))
            ))
            .is_empty()
        );
        assert_eq!(
            main(step(&mut m, Input::Applied(Ok(())))),
            vec![Effect::Apply {
                model: Some(Some("model-c".to_owned())),
                effort: None,
                preset: None,
            }]
        );
        // No wake came: no claim, and no third Apply.
        assert!(main(step(&mut m, Input::Applied(Ok(())))).is_empty());
        assert_eq!(m.state(), MemberState::Idle);
    }

    #[test]
    fn restart_needed_and_unsupported_reload_the_open_session() {
        for error in [
            DriverError::RestartNeeded("set_permission_preset"),
            DriverError::Unsupported("set_model"),
        ] {
            let mut m = idle();
            step(
                &mut m,
                Input::Edited(edited(|s| s.permission_preset = PermissionPreset::FullAuto)),
            );
            let effects = main(step(&mut m, Input::Applied(Err(error))));
            assert_eq!(
                effects,
                vec![Effect::DropDriver, Effect::Resume(SessionId::from("s0"))]
            );
            assert_eq!(m.state(), MemberState::Starting);
            // The resume of the same session: `idle`, then the claim, and
            // no second Apply.
            step(&mut m, Input::Resumed(Ok(())));
            let effects = main(step(&mut m, ready()));
            assert_eq!(effects, vec![Effect::Claim(input(2))]);
            assert_eq!(m.state(), MemberState::Idle);
        }
    }

    #[test]
    fn an_exit_during_the_call_restarts_once_with_no_second_launch() {
        let mut m = idle();
        step(
            &mut m,
            Input::Edited(edited(|s| s.permission_preset = PermissionPreset::FullAuto)),
        );
        step(&mut m, Input::Driver(DriverEvent::Exited { code: Some(1) }));
        let effects = main(step(
            &mut m,
            Input::Applied(Err(DriverError::RestartNeeded("x"))),
        ));
        let launches = effects
            .iter()
            .filter(|e| matches!(e, Effect::Resume(_) | Effect::Start))
            .count();
        assert_eq!(launches, 1, "{effects:?}");
    }

    #[test]
    fn other_errors_follow_the_m1_rows() {
        let mut m = idle();
        step(&mut m, Input::Edited(edited(|s| s.model = None)));
        step(
            &mut m,
            Input::Applied(Err(DriverError::LoginNeeded("x".into()))),
        );
        assert_eq!(m.state(), MemberState::Error);
        assert_eq!(
            m.status().error.map(|e| e.kind),
            Some(MemberErrorKind::LoginNeeded)
        );

        let mut m = idle();
        step(&mut m, Input::Edited(edited(|s| s.model = None)));
        step(
            &mut m,
            Input::Applied(Err(DriverError::Protocol("bad".into()))),
        );
        assert_eq!(m.state(), MemberState::Error);
        assert_eq!(
            m.status().error.map(|e| e.kind),
            Some(MemberErrorKind::Other)
        );

        let mut m = idle();
        step(&mut m, Input::Edited(edited(|s| s.model = None)));
        let effects = main(step(
            &mut m,
            Input::Applied(Err(DriverError::Exited { code: None })),
        ));
        assert_eq!(
            effects,
            vec![Effect::DropDriver, Effect::Resume(SessionId::from("s0"))]
        );
    }

    #[test]
    fn an_edit_in_error_only_keeps_the_settings() {
        let mut m = in_error();
        let new = edited(|s| s.model = Some("model-b".to_owned()));
        assert!(main(step(&mut m, Input::Edited(new))).is_empty());
        // Retry: the start reads the row, so no Apply follows.
        let effects = main(step(&mut m, Input::Retry));
        assert_eq!(effects, vec![Effect::Resume(SessionId::from("s0"))]);
        step(&mut m, Input::Resumed(Ok(())));
        assert_eq!(main(step(&mut m, ready())), vec![Effect::Claim(input(3))]);
    }

    #[test]
    fn applied_in_error_changes_nothing() {
        let mut m = idle();
        step(&mut m, Input::Edited(edited(|s| s.model = None)));
        // A Stop while the call is pending.
        step(&mut m, Input::Stop { end_session: false });
        let effects = main(step(&mut m, Input::Applied(Ok(()))));
        assert!(effects.is_empty(), "{effects:?}");
        assert_eq!(m.state(), MemberState::Stopped);
    }

    #[test]
    fn a_reload_in_a_rate_limited_hold_keeps_the_hold() {
        let mut m = idle();
        step(&mut m, Input::Wake);
        let hold = Hold {
            reason: HoldReason::RateLimited,
            until: Some(1_000),
        };
        step(&mut m, Input::ClaimHeld(input(2), hold));
        assert_eq!(m.state(), MemberState::Held);
        step(
            &mut m,
            Input::Edited(edited(|s| s.permission_preset = PermissionPreset::FullAuto)),
        );
        let effects = main(step(
            &mut m,
            Input::Applied(Err(DriverError::RestartNeeded("x"))),
        ));
        assert!(effects.contains(&Effect::Resume(SessionId::from("s0"))));
        step(&mut m, Input::Resumed(Ok(())));
        let effects = main(step(&mut m, ready()));
        assert!(effects.is_empty(), "{effects:?}");
        assert_eq!(m.state(), MemberState::Held);
    }

    // ---- Start fresh (section 9.4) ----

    #[test]
    fn start_fresh_in_error_ends_the_session_and_starts_a_new_one() {
        let mut m = in_error();
        let effects = main(step(&mut m, Input::StartFresh));
        assert_eq!(
            effects,
            vec![
                Effect::EndSession,
                Effect::Start,
                Effect::RoomEvent(RoomEventKind::Restarted {
                    member: MemberId::from(""),
                    reason: RestartReason::StartFresh,
                    trigger: None,
                }),
            ]
        );
        assert_eq!(m.state(), MemberState::Starting);
        assert_eq!(m.open_session(), None);
        // The first turn of the new session is `StartFresh`.
        let effects = main(step(&mut m, Input::Started(Ok(SessionId::from("s1")))));
        assert!(effects.is_empty(), "{effects:?}");
        let effects = main(step(
            &mut m,
            Input::Driver(DriverEvent::SessionReady {
                session_id: SessionId::from("s1"),
                route: Route::Subscription,
            }),
        ));
        assert_eq!(
            effects,
            vec![Effect::PromptFirstTurn(input(3), FirstTurnKind::StartFresh)]
        );
    }

    #[test]
    fn start_fresh_outside_error_is_refused() {
        for mut m in [idle(), running(), claiming()] {
            let effects = main(step(&mut m, Input::StartFresh));
            assert_eq!(
                effects,
                vec![Effect::Reply(Err(SupervisorError::NotRunning))]
            );
        }
    }
}
