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
//! `mod.rs` also calls three helpers of this file (#280): [`Machine::on_launch`]
//! at each `Start` and `Resume`, [`Machine::apply_due`] when a batch comes
//! for an open claim, and [`Machine::due_start_fresh`] at each step in
//! `error` with no call pending.
//!
//! The rows of section 10.1:
//!
//! - **Edit.** `Edited(settings)` keeps the new settings. The policy and the
//!   threshold apply at once (`context.rs` reads them). The role and the
//!   prompt go to the agent in the `[you]` block of the hub. In `error` and
//!   `stopped` an Edit changes only the settings: the next start reads the
//!   member row, so the next process has them.
//! - **The values of the process.** Each launch reads the member row, so
//!   [`Machine::on_launch`] sets the values of the process to the settings.
//!   The actor reads the row at the Edit command, before it gives `Edited`,
//!   so a launch never has older values than the machine. A launch that
//!   read the row after a later Edit can get the same values one more time
//!   in an `Apply`; that is harmless.
//! - **The apply step.** At the next step to `idle` (also `held`) with no
//!   claim open, the model, the effort or the preset that differ from the
//!   values of the process go to the driver: `Apply` with only the changed
//!   parts. No claim occurs while the call is pending. A batch that comes
//!   for a claim that was open at the Edit returns with no attempt, and the
//!   member claims again after the apply step. The actor gives this order:
//!   it reads its inbox only when its queue is empty, so the command of an
//!   Edit can wait behind the answer of a claim. When a claim gives a batch,
//!   the actor thus reads the member row first and gives `Edited` before
//!   `Claimed` when the settings changed (`actor::session::edited_before_batch`).
//!   The hub writes the row before it answers the Edit, and the same hub
//!   task answers the claim. Thus a batch that the hub gives out after the
//!   Edit committed starts with the new values. A batch that the hub gave
//!   out before the commit can still start with the old values, also after
//!   the Edit command returned (`docs/design-m3.md`, 10.1).
//! - **`Applied(Ok)`**: the process has the new values. The claim follows.
//! - **`Applied(Err(RestartNeeded))` or `Err(Unsupported)`**: the reload
//!   (`DropDriver`, then the M1 `Resume` of the open session with the new
//!   `LaunchConfig`; `starting`, then `idle`). The reload is due at the end
//!   of the step (`advance` calls [`Machine::due_apply_step`]): an exit of
//!   the process that the call saw takes effect first, and its restart
//!   reads the new settings and clears the reload. A reload in a
//!   rate-limited hold keeps the hold, as the restart of issue #248 does.
//! - **Other errors**: the M1 rows of a failed driver call. A login error
//!   gives `error` (`LoginNeeded`), an exit or `TurnRunning` gives one
//!   automatic restart, each other error gives `error` (`Other`). As in
//!   `on_prompted`, `Err(Exited)` runs `on_exit` here, and `mod.rs` does
//!   not run it again for an `Exited` event of the same call.
//! - **Start fresh** (section 9.4): only in `error` (else `NotRunning`).
//!   The effects `EndSession`, `DropDriver`, `Start`, the first turn
//!   `StartFresh`, and `RoomEvent(Restarted { StartFresh })`. While the
//!   call of the failed step is still pending, Start fresh waits for its
//!   result, as Retry does (`retry_pending`).
//!
//! M4 (`docs/design-m4.md`, sections 6.3 and 13.1): the hooks of the
//! release of the API-key route and of `RouteChanged`. `mod.rs` calls
//! [`on_release_key_route`] for `Input::ReleaseKeyRoute`, [`release_gate`]
//! at the first line of `advance`, in the `SessionReady` arm (before the
//! first turn) and in the `Claimed` arm (a batch of the open claim),
//! [`on_session_ready`] in the `SessionReady` arm (with the route of the last
//! session still in `Machine.route`), and [`on_effect_failed`] for a failed
//! `DropHandoffNote`. Issue 1.3 fills them; until then they keep the M3
//! behaviour: no release, no event.

use super::{Effect, Machine, MachineSetup};
use crate::drivers::{DriverError, DriverResult};
use crate::model::Route;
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
pub struct SessionPart {
    /// The values that the current process has, as far as the machine
    /// knows.
    process: ProcessValues,
    /// The values of the `Apply` call that is pending.
    applying: Option<ProcessValues>,
    /// `Apply` gave `RestartNeeded` or `Unsupported`: the reload is due.
    reload_due: bool,
    /// Start fresh came in `error` while a call was pending.
    fresh_pending: bool,
    /// Test only, until issue 1.3 adds `release_owed`: the gate drops the
    /// driver one time at the first moment with no call and no turn. The
    /// tests of the glue use it to prove where `release_gate` runs.
    #[cfg(test)]
    pub(super) test_gate: bool,
}

impl std::fmt::Debug for SessionPart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionPart")
            .field("applying", &self.applying.is_some())
            .field("reload_due", &self.reload_due)
            .field("fresh_pending", &self.fresh_pending)
            .finish_non_exhaustive()
    }
}

impl SessionPart {
    pub(super) fn new(setup: &MachineSetup) -> Self {
        Self {
            process: ProcessValues::of(&setup.settings),
            applying: None,
            reload_due: false,
            fresh_pending: false,
            #[cfg(test)]
            test_gate: false,
        }
    }
}

impl Machine {
    /// `Input::StartFresh` (section 9.4). Only in `error`; else
    /// `NotRunning`. While a call is pending it waits for the result.
    pub(super) fn on_start_fresh(&mut self, out: &mut Vec<Effect>) {
        if self.state != MemberState::Error {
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
        if self.call.is_some() {
            // `advance` starts it when the call ended (`due_start_fresh`).
            Self::log(out, "Start fresh waits for the pending call");
            self.retry_pending = false;
            self.session.fresh_pending = true;
            return;
        }
        self.start_fresh_now(out);
    }

    /// A Start fresh that waited for a call, at a step in `error` with no
    /// call pending. `mod.rs` calls it from `advance`.
    pub(super) fn due_start_fresh(&mut self, out: &mut Vec<Effect>) {
        if self.state == MemberState::Error
            && self.call.is_none()
            && std::mem::take(&mut self.session.fresh_pending)
        {
            self.start_fresh_now(out);
        }
    }

    /// The effects of Start fresh. No call is pending.
    fn start_fresh_now(&mut self, out: &mut Vec<Effect>) {
        self.session.applying = None;
        self.session.fresh_pending = false;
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
            // The next start reads the member row (`on_launch`): no driver
            // call.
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
        if !self.apply_due() {
            return false;
        }
        let target = ProcessValues::of(&self.settings);
        let process = &self.session.process;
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
                if let Some(applied) = applying {
                    self.session.process = applied;
                }
            }
            Err(DriverError::RestartNeeded(_) | DriverError::Unsupported(_)) => {
                // `advance` reloads at the end of this step. The new
                // process reads the member row.
                Self::log(out, "the edited settings need a new process");
                self.session.reload_due = true;
            }
            Err(error) => {
                // Each path below starts a new process or goes to `error`:
                // the next process reads the member row (`on_launch`).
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
        Self::log(out, "Applied after the member error");
    }

    /// A `Start` or a `Resume` (`mod.rs`, `launch`): the new process reads
    /// the member row, so it has the settings, and no reload is due. A
    /// Start fresh that waited ends: the launch replaces it.
    pub(super) fn on_launch(&mut self) {
        self.session.process = ProcessValues::of(&self.settings);
        self.session.reload_due = false;
        self.session.fresh_pending = false;
    }

    /// The model, the effort or the preset of the settings differ from the
    /// values of the process, or a reload is due. `mod.rs` asks it when a
    /// batch comes for an open claim: such a batch returns, so that the
    /// apply step runs first (section 10.1).
    pub(super) fn apply_due(&self) -> bool {
        self.session.reload_due || self.session.process != ProcessValues::of(&self.settings)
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

/// M4 (section 6.3): `Input::ReleaseKeyRoute` of the provider of the member.
/// Sets `release_owed` when a driver exists or a launch is in flight, unless
/// the route of that driver is known and is `Subscription`.
pub(super) fn on_release_key_route(machine: &mut Machine, out: &mut Vec<Effect>) {
    let _ = &machine.session;
    Machine::log(out, "ReleaseKeyRoute: the release is not built yet");
}

/// M4 (section 6.3): with `release_owed`, `DropDriver` at the first moment
/// with no turn and no step, before each other effect of the step that
/// starts work. `true` when it gave `DropDriver`: then the caller gives no
/// other effect in this step.
///
/// The caller in `try_ready` sees a complete launch with no call, in each
/// order of `SessionReady` and the result of `start` or `resume`. At
/// `SessionReady` the launch call is still pending: the first turn starts
/// only from `try_ready`. `release_gate` also runs at the first line of
/// `advance`, before the checks of `Stopped` and of a pending call, so the
/// hook must check both itself.
pub(super) fn release_gate(machine: &mut Machine, out: &mut Vec<Effect>) -> bool {
    #[cfg(test)]
    if machine.session.test_gate
        && machine.driver
        && machine.call.is_none()
        && machine.launch.is_none()
        && machine.turn.is_none()
        && machine.cli_turn.is_none()
    {
        machine.session.test_gate = false;
        machine.drop_driver(out);
        return true;
    }
    let _ = (&machine.session, out);
    false
}

/// M4 (section 6.3): the `SessionReady` of a launch with the route `route`.
/// `Machine.route` still holds the route of the last session (from
/// `MachineSetup.last_route` at the start of the actor). Gives
/// `RoomEvent(RouteChanged)` when the route changed (not for `None` to
/// `Subscription`), and clears `release_owed` on `Subscription`.
pub(super) fn on_session_ready(machine: &mut Machine, route: Route, out: &mut Vec<Effect>) {
    let _ = (&machine.session, route, out);
}

/// M4 (section 13.1): a failed `DropHandoffNote`. The Start fresh waits for
/// it, with the backoff of design 4.2.
pub(super) fn on_effect_failed(machine: &mut Machine, effect: Effect, out: &mut Vec<Effect>) {
    let _ = (&machine.session, effect);
    Machine::log(out, "DropHandoffNote failed; it is not built yet");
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
        setup.capabilities.permission_requests = true;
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

    /// Review round 1 of PR #299, P2-2: a batch for a claim that was open
    /// at the Edit returns with no attempt. The apply step runs first, then
    /// the member claims again and prompts with the new values.
    #[test]
    fn a_batch_of_a_claim_open_at_the_edit_waits_for_the_apply_step() {
        let mut m = claiming();
        let new = edited(|s| s.permission_preset = PermissionPreset::Ask);
        assert!(main(step(&mut m, Input::Edited(new))).is_empty());
        let effects = main(step(&mut m, Input::Claimed(input(1), Some(batch()))));
        assert_eq!(
            effects,
            vec![
                Effect::FinishInputs {
                    inputs: vec![input(1)],
                    turn: None,
                    outcome: InputOutcome::Retry {
                        count_attempt: false
                    },
                },
                Effect::Apply {
                    model: None,
                    effort: None,
                    preset: Some(PermissionPreset::Ask),
                },
            ]
        );
        assert_eq!(m.state(), MemberState::Idle);
        assert_eq!(
            main(step(&mut m, Input::Applied(Ok(())))),
            vec![Effect::Claim(input(2))]
        );
        let effects = main(step(&mut m, Input::Claimed(input(2), Some(batch()))));
        assert!(
            matches!(effects.as_slice(), [Effect::Prompt(id, ..)] if *id == input(2)),
            "{effects:?}"
        );
    }

    /// Review round 1 of PR #299, P2-2: with a reload, the batch also
    /// waits, and the claim follows the resume.
    #[test]
    fn a_batch_of_a_claim_open_at_the_edit_waits_for_the_reload() {
        let mut m = claiming();
        step(
            &mut m,
            Input::Edited(edited(|s| s.permission_preset = PermissionPreset::FullAuto)),
        );
        step(&mut m, Input::Claimed(input(1), Some(batch())));
        let effects = main(step(
            &mut m,
            Input::Applied(Err(DriverError::RestartNeeded("x"))),
        ));
        assert_eq!(
            effects,
            vec![Effect::DropDriver, Effect::Resume(SessionId::from("s0"))]
        );
        step(&mut m, Input::Resumed(Ok(())));
        assert_eq!(main(step(&mut m, ready())), vec![Effect::Claim(input(2))]);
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
        assert_eq!(
            effects,
            vec![Effect::DropDriver, Effect::Resume(SessionId::from("s0"))]
        );
        // Review round 1 of PR #299, P2-1: the restart of the exit clears
        // the reload, so the member claims after it and does not reload
        // again.
        step(&mut m, Input::Resumed(Ok(())));
        assert_eq!(main(step(&mut m, ready())), vec![Effect::Claim(input(2))]);
        assert_eq!(m.state(), MemberState::Idle);
    }

    /// Review round 1 of PR #299, P1-1: a process that exits during the
    /// call sends `Exited` and returns `Err(Exited)`. That is one exit: one
    /// automatic restart, not `error`. Also with the result alone.
    #[test]
    fn an_exit_with_the_result_exited_restarts_one_time() {
        for seen in [true, false] {
            let mut m = idle();
            step(&mut m, Input::Edited(edited(|s| s.model = None)));
            if seen {
                step(&mut m, Input::Driver(DriverEvent::Exited { code: Some(1) }));
            }
            let effects = main(step(
                &mut m,
                Input::Applied(Err(DriverError::Exited { code: Some(1) })),
            ));
            assert_eq!(
                effects,
                vec![Effect::DropDriver, Effect::Resume(SessionId::from("s0"))],
                "seen: {seen}"
            );
            assert_eq!(m.state(), MemberState::Starting, "seen: {seen}");
            step(&mut m, Input::Resumed(Ok(())));
            assert_eq!(main(step(&mut m, ready())), vec![Effect::Claim(input(2))]);
        }
    }

    /// Review round 1 of PR #299, P3-3: an Edit in a hold of a paused room
    /// applies at once; the claim after the reload goes to the hub, which
    /// holds it again.
    #[test]
    fn an_edit_in_a_paused_hold_applies_at_once() {
        let mut m = idle();
        step(&mut m, Input::Wake);
        let hold = Hold {
            reason: HoldReason::RoomPaused,
            until: None,
        };
        step(&mut m, Input::ClaimHeld(input(2), hold));
        assert_eq!(m.state(), MemberState::Held);
        let effects = main(step(
            &mut m,
            Input::Edited(edited(|s| s.permission_preset = PermissionPreset::FullAuto)),
        ));
        assert_eq!(
            effects,
            vec![Effect::Apply {
                model: None,
                effort: None,
                preset: Some(PermissionPreset::FullAuto),
            }]
        );
        let effects = main(step(
            &mut m,
            Input::Applied(Err(DriverError::RestartNeeded("x"))),
        ));
        assert_eq!(
            effects,
            vec![Effect::DropDriver, Effect::Resume(SessionId::from("s0"))]
        );
        step(&mut m, Input::Resumed(Ok(())));
        assert_eq!(main(step(&mut m, ready())), vec![Effect::Claim(input(3))]);
    }

    /// Review round 1 of PR #299, P3-3: an Edit in `needs_approval` waits
    /// for the end of the turn; the apply step comes before the claim.
    #[test]
    fn an_edit_in_needs_approval_applies_after_the_turn() {
        let mut m = running();
        step(
            &mut m,
            Input::Driver(DriverEvent::PermissionRequest(Box::new(
                crate::drivers::PermissionRequest {
                    id: crate::model::PermissionId::from("p1"),
                    tool: "Bash".to_owned(),
                    input: serde_json::json!({}),
                    key: "p1".to_owned(),
                    note: None,
                },
            ))),
        );
        assert_eq!(m.state(), MemberState::NeedsApproval);
        let effects = main(step(
            &mut m,
            Input::Edited(edited(|s| s.model = Some("model-b".to_owned()))),
        ));
        assert!(
            !effects.iter().any(|e| matches!(e, Effect::Apply { .. })),
            "{effects:?}"
        );
        let effects = complete(&mut m, "t2", 2);
        assert!(
            !effects.iter().any(|e| matches!(e, Effect::Claim(_))),
            "{effects:?}"
        );
        assert!(
            matches!(effects.last(), Some(Effect::Apply { .. })),
            "{effects:?}"
        );
    }

    /// Review round 1 of PR #299, P3-1: Start fresh while the call of the
    /// failed step is pending waits for its result, as Retry does.
    #[test]
    fn start_fresh_waits_for_a_pending_call_in_error() {
        let mut m = idle();
        step(&mut m, Input::Edited(edited(|s| s.model = None)));
        // A login error of the CLI while `Apply` is pending.
        step(
            &mut m,
            Input::Driver(DriverEvent::Error {
                message: "x".into(),
                kind: crate::drivers::ErrorKind::LoginNeeded,
                recoverable: false,
            }),
        );
        assert_eq!(m.state(), MemberState::Error, "{m:?}");
        assert!(main(step(&mut m, Input::StartFresh)).is_empty());
        let effects = main(step(&mut m, Input::Applied(Ok(()))));
        assert_eq!(
            effects,
            vec![
                Effect::DropDriver,
                Effect::EndSession {
                    vendor: SessionId::from("s0"),
                    keep_note: false,
                },
                Effect::Start,
                Effect::RoomEvent(RoomEventKind::Restarted {
                    member: MemberId::from(""),
                    reason: RestartReason::StartFresh,
                    trigger: None,
                }),
            ]
        );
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
                Effect::EndSession {
                    vendor: SessionId::from("s0"),
                    keep_note: false,
                },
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

    // ---- M4 (`docs/design-m4.md`, section 6.3): the place of the gate ----

    fn key_ready(session: &str) -> Input {
        Input::Driver(DriverEvent::SessionReady {
            session_id: SessionId::from(session),
            route: Route::ApiKey,
        })
    }

    fn gated(m: &mut Machine) {
        m.session.test_gate = true;
    }

    /// P1-1 of the review of PR #338: each driver sends `SessionReady`
    /// before `start` returns, so the launch is complete only at `Started`.
    /// The gate must run there, before `PromptFirstTurn`.
    #[test]
    fn the_gate_runs_before_the_first_turn_when_session_ready_comes_first() {
        let mut m = Machine::with_setup(MachineSetup::with_session(None), counter());
        step(&mut m, Input::Begin);
        gated(&mut m);
        assert!(main(step(&mut m, key_ready("s1"))).is_empty());
        let effects = main(step(&mut m, Input::Started(Ok(SessionId::from("s1")))));
        assert!(effects.contains(&Effect::DropDriver), "{effects:?}");
        assert!(
            !effects
                .iter()
                .any(|effect| matches!(effect, Effect::PromptFirstTurn(..))),
            "{effects:?}"
        );
    }

    /// The other order: the result of `start` first, then `SessionReady`.
    #[test]
    fn the_gate_runs_before_the_first_turn_when_the_start_result_comes_first() {
        let mut m = Machine::with_setup(MachineSetup::with_session(None), counter());
        step(&mut m, Input::Begin);
        gated(&mut m);
        assert!(main(step(&mut m, Input::Started(Ok(SessionId::from("s1"))))).is_empty());
        let effects = main(step(&mut m, key_ready("s1")));
        assert!(effects.contains(&Effect::DropDriver), "{effects:?}");
        assert!(
            !effects
                .iter()
                .any(|effect| matches!(effect, Effect::PromptFirstTurn(..))),
            "{effects:?}"
        );
    }

    /// A resume: the gate runs before `idle` and the claim.
    #[test]
    fn the_gate_runs_before_the_claim_after_a_resume() {
        let mut setup = MachineSetup::with_session(Some(SessionId::from("s0")));
        setup.settings = settings();
        let mut m = Machine::with_setup(setup, counter());
        step(&mut m, Input::Begin);
        gated(&mut m);
        step(&mut m, key_ready("s0"));
        let effects = main(step(&mut m, Input::Resumed(Ok(()))));
        assert!(effects.contains(&Effect::DropDriver), "{effects:?}");
        assert!(
            !effects
                .iter()
                .any(|effect| matches!(effect, Effect::Claim(_))),
            "{effects:?}"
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
