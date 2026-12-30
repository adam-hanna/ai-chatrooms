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
//! M4 (`docs/design-m4.md`, sections 6.3, 13.1 and 13.2): the release of
//! the API-key route, `RouteChanged`, and #311. `mod.rs` calls
//! [`on_release_key_route`] for `Input::ReleaseKeyRoute`, [`release_gate`]
//! at the first line of `advance`, in `try_ready` when a launch is complete
//! (before the first turn and before `idle`) and in the `Claimed` arm (a
//! batch of the open claim), [`on_session_ready`] in the `SessionReady` arm
//! (with the route of the last session still in `Machine.route`), and
//! [`on_effect_failed`] for a failed `DropHandoffNote`.
//!
//! - **The flag (6.3).** `ReleaseKeyRoute` sets `release_owed` when a driver
//!   exists or a launch is in flight, unless the route of that driver is
//!   known and is `Subscription`: the `SessionReady` of the launch in
//!   flight, else the route of the last `SessionReady` (the route of the
//!   live driver). The rule is stated by the driver, not by the last known
//!   route of the member.
//! - **The gate (6.3).** With `release_owed`, at the first moment with no
//!   call, no launch, no turn and no turn of the CLI: `SetStatus(starting)`,
//!   `DropDriver`, then the launch of the same session (`Resume`, or `Start`
//!   for a new session that never ran a turn). The new launch calls
//!   `ProviderService::ready` again: with the opt-in off it gives the M1
//!   error, and the member shows it. The machine starts no driver by itself
//!   after a `DropDriver` in `idle`, so the gate starts the launch. A
//!   rate-limited hold stays over the launch, as for a reload (#248). In
//!   `error` the gate only clears the flag: `advance` drops the driver at
//!   the first moment with no call, and each path out of `error` launches a
//!   new driver.
//! - **`RouteChanged` (6.3).** A `SessionReady` whose route differs from the
//!   route of the last session gives `RoomEvent(RouteChanged)`, except
//!   `None` to `Subscription` (a new member on the subscription). A
//!   `SessionReady` on `Subscription` clears `release_owed`.
//! - **#311 (13.1).** Each Start fresh gives `DropHandoffNote` before the
//!   end of the open row and before its `Start` (with no open row, no row
//!   ends; a row whose `OpenSession` failed ends no row either). A failed
//!   write comes back as `EffectFailed` after the backoff of the actor, and
//!   the machine sends it again while the first turn `StartFresh` did not
//!   complete.

use super::{Effect, Machine, MachineSetup};
use crate::drivers::{DriverError, DriverResult};
use crate::model::Route;
use crate::model::{
    AgentSettings, Effort, FirstTurnKind, HoldReason, MemberErrorKind, MemberId, MemberState,
    PermissionPreset, RestartReason, RoomEventKind,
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
    /// M4 (`docs/design-m4.md`, section 6.3): `ReleaseKeyRoute` came, and
    /// the driver (or the launch in flight) can be on the API key. The gate
    /// drops it at the first moment with no turn and no step.
    release_owed: bool,
}

impl std::fmt::Debug for SessionPart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionPart")
            .field("applying", &self.applying.is_some())
            .field("reload_due", &self.reload_due)
            .field("fresh_pending", &self.fresh_pending)
            .field("release_owed", &self.release_owed)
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
            release_owed: false,
        }
    }

    /// The preset of the current process, as far as the machine knows
    /// (issue #500: `MemberStatus::process_preset`).
    pub(super) fn process_preset(&self) -> PermissionPreset {
        self.process.preset
    }

    /// `release_owed` is set (`docs/design-m4.md`, section 6.3). Issue 3.1
    /// reads it for "can steer" (section 7.6).
    #[allow(dead_code, reason = "machine/steer.rs reads it (issue 3.1)")]
    pub(super) fn release_owed(&self) -> bool {
        self.release_owed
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
        // #311 (`docs/design-m4.md`, section 13.1): with no open row, no row
        // ends, so the note of the newest ended row would wait for the next
        // start. A stop of the core before the first turn of the new session
        // completes would then give a `Handoff` start with that old note.
        // The machine can also think that a row is open when its
        // `OpenSession` failed and waits for a retry: then the `EndSession`
        // below ends no row either. So the drop comes at each Start fresh,
        // before the end of the row. With a row that ended with no note, or
        // an open row that is ready, it writes nothing.
        out.push(Effect::DropHandoffNote);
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
                    let preset_changed = applied.preset != self.session.process.preset;
                    self.session.process = applied;
                    // Issue #500: the UI shows the preset of the process.
                    if preset_changed {
                        self.set_status(out);
                    }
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
    /// Returns `true` when the preset of the process changed (issue #500).
    pub(super) fn on_launch(&mut self) -> bool {
        let target = ProcessValues::of(&self.settings);
        let preset_changed = target.preset != self.session.process.preset;
        self.session.process = target;
        self.session.reload_due = false;
        self.session.fresh_pending = false;
        preset_changed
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
/// the route of that driver is known and is `Subscription`. `advance` runs
/// the gate at the end of this step, so an idle member drops its driver in
/// the step, and the actor answers after it.
pub(super) fn on_release_key_route(machine: &mut Machine, out: &mut Vec<Effect>) {
    // `driver` is true from the `Start` or `Resume` of a launch until the
    // drop of its driver: a launch in flight also has it.
    if !machine.driver {
        Machine::log(
            out,
            "ReleaseKeyRoute with no driver: the next start chooses its route",
        );
        return;
    }
    let known = match &machine.launch {
        // A launch in flight: the route of its `SessionReady`, if it came.
        Some(launch) => launch.ready,
        // The call of a launch is pending, but the machine dropped its
        // progress (an error): the route is not known.
        None if matches!(machine.call, Some(super::Call::Launch { .. })) => None,
        // The launch is complete: `Machine.route` is the route of the
        // `SessionReady` of this driver.
        None => machine.route,
    };
    if known == Some(Route::Subscription) {
        Machine::log(
            out,
            "ReleaseKeyRoute: the driver is on the subscription; nothing to release",
        );
        return;
    }
    Machine::log(
        out,
        "ReleaseKeyRoute: the driver goes at the first moment with no turn and no step",
    );
    machine.session.release_owed = true;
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
///
/// When it drops the driver, it also starts the launch of the same session
/// with a new `ProviderService::ready` (`SetStatus(starting)`, `DropDriver`,
/// `Resume` or `Start`): after a `DropDriver` the machine starts no driver
/// by itself. In `try_ready` the rows of the launch that ended stay: an
/// adopted session has its `OpenSession { Adopted }`, so the new launch
/// resumes it; a new session (`new_session`) never ran a turn, so the new
/// launch is a `Start` with the same first turn kind.
pub(super) fn release_gate(machine: &mut Machine, out: &mut Vec<Effect>) -> bool {
    if !machine.session.release_owed {
        return false;
    }
    if machine.state == MemberState::Stopped || !machine.driver {
        // No driver: the next start chooses its route.
        machine.session.release_owed = false;
        return false;
    }
    if machine.state == MemberState::Error {
        // `advance` drops the driver at the first moment with no call, and
        // each way out of `error` (Retry, Start fresh) launches a new driver
        // with a new `ready()`. No turn and no step starts in `error`.
        machine.session.release_owed = false;
        return false;
    }
    if machine.call.is_some()
        || machine.launch.is_some()
        || machine.turn.is_some()
        || machine.cli_turn.is_some()
    {
        // A turn or a step runs, or a launch did not end: wait for its end.
        return false;
    }
    machine.session.release_owed = false;
    Machine::log(
        out,
        "the API-key route is released: a new process, with the route of a new check",
    );
    // A new session that never ran a turn is not durable: the new launch
    // starts it again (`launch` clears it too).
    machine.new_session = None;
    machine.keep_rate_hold_for_reload();
    if machine.state != MemberState::Starting {
        machine.state = MemberState::Starting;
        machine.error = None;
        machine.hold = None;
        machine.set_status(out);
    }
    // An automatic restart that the release interrupts stays one.
    let restarting = machine.restarting;
    machine.launch(restarting, out);
    true
}

/// M4 (section 6.3): the `SessionReady` of a launch with the route `route`.
/// `Machine.route` still holds the route of the last session (from
/// `MachineSetup.last_route` at the start of the actor). Gives
/// `RoomEvent(RouteChanged)` when the route changed (not for `None` to
/// `Subscription`), and clears `release_owed` on `Subscription`.
///
/// With the event, a `SetStatus` with the new route comes after it (review
/// of PR #341, P1-2). The actor reads `last_route` from the stored status,
/// so a restart of the app during the first turn, or after the gate dropped
/// the driver in `try_ready`, gives no second event. A stop between the two
/// effects gives a second event, not a lost one. `None` to `Subscription`
/// gives neither: a stored `None` gives no event for `Subscription` either,
/// and the next `SetStatus` (the end of the first turn) writes the route.
pub(super) fn on_session_ready(machine: &mut Machine, route: Route, out: &mut Vec<Effect>) {
    if route == Route::Subscription && machine.session.release_owed {
        // The new driver is not on the key.
        Machine::log(
            out,
            "the new driver is on the subscription; nothing to release",
        );
        machine.session.release_owed = false;
    }
    let last = machine.route;
    if last == Some(route) {
        return;
    }
    if last.is_none() && route == Route::Subscription {
        return;
    }
    Machine::log(out, format!("the route changed to {}", route.as_str()));
    // The actor writes the ID of its member into the event.
    out.push(Effect::RoomEvent(RoomEventKind::RouteChanged {
        member: MemberId::from(""),
        route,
    }));
    // The glue sets the same value after this hook.
    machine.route = Some(route);
    machine.set_status(out);
}

/// M4 (section 13.1): a failed `DropHandoffNote`. The actor gives it after
/// the backoff of design 4.2. The machine sends it again while the first
/// turn of the Start fresh did not complete (the kind `StartFresh` waits for
/// the next start or for the resume). After that, the old note does not
/// matter: `start_facts` gives a note only for a session that is not ready,
/// and a later handoff writes its own note, which a late drop must not
/// clear. So it is not sent again while the call `EndHandoff` is pending
/// (review of PR #341, P3-1): the actor wrote the new note inside the
/// effect `EndSessionWithNote`, before `HandoffEnded` comes, and the old
/// row is ended, so a drop would clear the new note.
pub(super) fn on_effect_failed(machine: &mut Machine, effect: Effect, out: &mut Vec<Effect>) {
    if !matches!(effect, Effect::DropHandoffNote) {
        Machine::log(out, "a session effect failed; it is ignored");
        return;
    }
    let fresh_waits = machine.start_kind == FirstTurnKind::StartFresh
        || machine.resume_kind == Some(FirstTurnKind::StartFresh);
    let note_written = matches!(machine.call, Some(super::Call::EndHandoff));
    if fresh_waits && !note_written {
        Machine::log(out, "DropHandoffNote failed; send it again");
        out.push(effect);
    } else {
        Machine::log(
            out,
            "DropHandoffNote failed after the first turn of the Start fresh or during a handoff write; it is not sent again",
        );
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
    use crate::model::StopBy;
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
        claiming_with(settings())
    }

    /// As [`claiming`], with `settings`.
    fn claiming_with(settings: AgentSettings) -> Machine {
        let mut setup = MachineSetup::with_session(Some(SessionId::from("s0")));
        setup.settings = settings;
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

    // ---- The preset of the process (issue #500, section 19.4) ----

    /// The process preset of each `SetStatus` of `effects`, in order.
    fn process_presets(effects: &[Effect]) -> Vec<Option<PermissionPreset>> {
        effects
            .iter()
            .filter_map(|effect| match effect {
                Effect::SetStatus(status) => Some(status.process_preset),
                _ => None,
            })
            .collect()
    }

    fn usage() -> Input {
        Input::Driver(DriverEvent::Usage {
            context_tokens: 10,
            context_window: Some(100),
            input: 1,
            output: 1,
        })
    }

    /// Verify round of PR #516, P2-A (N2): an Edit away from Full auto
    /// during a turn. Each status until the apply reports the preset of
    /// the process (Full auto), not the new preset of the row.
    #[test]
    fn a_status_during_a_turn_after_an_edit_reports_the_preset_of_the_process() {
        let mut m = claiming_with(edited(|s| s.permission_preset = PermissionPreset::FullAuto));
        step(&mut m, Input::Claimed(input(1), None));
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
        assert_eq!(
            process_presets(&step(&mut m, usage())),
            [Some(PermissionPreset::FullAuto)]
        );
        // Off: the row has Edit in worktree, the process still Full auto.
        step(
            &mut m,
            Input::Edited(edited(|s| {
                s.permission_preset = PermissionPreset::EditWorktree
            })),
        );
        assert_eq!(
            process_presets(&step(&mut m, usage())),
            [Some(PermissionPreset::FullAuto)]
        );
        // The turn ends; the apply is due. Still Full auto until it is done.
        let effects = step(
            &mut m,
            Input::Driver(DriverEvent::TurnCompleted {
                turn_id: TurnId::from("t2"),
                stop: StopReason::Completed,
                inputs: vec![input(2)],
            }),
        );
        assert!(
            process_presets(&effects)
                .iter()
                .all(|preset| *preset == Some(PermissionPreset::FullAuto)),
            "{effects:?}"
        );
        assert_eq!(
            process_presets(&step(&mut m, usage())),
            [Some(PermissionPreset::FullAuto)]
        );
    }

    /// Verify round of PR #516, P2-A (N1): a live change that the driver
    /// confirms sends one status with the new preset of the process, with
    /// no other input (an idle agent gets no next status for ever).
    #[test]
    fn a_confirmed_live_change_sends_a_status_with_the_new_process_preset() {
        let mut m = claiming_with(edited(|s| s.permission_preset = PermissionPreset::FullAuto));
        step(&mut m, Input::Claimed(input(1), None));
        assert_eq!(m.state(), MemberState::Idle);
        let new = edited(|s| s.permission_preset = PermissionPreset::EditWorktree);
        assert_eq!(
            main(step(&mut m, Input::Edited(new))),
            vec![Effect::Apply {
                model: None,
                effort: None,
                preset: Some(PermissionPreset::EditWorktree),
            }]
        );
        // The call is pending: the process still has Full auto.
        assert_eq!(
            process_presets(&step(&mut m, usage())),
            [Some(PermissionPreset::FullAuto)]
        );
        let effects = step(&mut m, Input::Applied(Ok(())));
        assert_eq!(
            process_presets(&effects),
            [Some(PermissionPreset::EditWorktree)]
        );
        // A change of the model alone sends no status of the preset.
        let effects = step(
            &mut m,
            Input::Edited(edited(|s| {
                s.permission_preset = PermissionPreset::EditWorktree;
                s.model = Some("model-b".to_owned());
            })),
        );
        assert!(process_presets(&effects).is_empty(), "{effects:?}");
        assert!(process_presets(&step(&mut m, Input::Applied(Ok(())))).is_empty());
    }

    /// Verify round of PR #516, P2-A: a change that needs a new process
    /// reports the old preset until the reload, and the new preset from the
    /// launch of the new process on.
    #[test]
    fn a_restart_type_change_reports_the_new_preset_from_the_launch() {
        let mut m = claiming_with(edited(|s| s.permission_preset = PermissionPreset::FullAuto));
        step(&mut m, Input::Claimed(input(1), None));
        step(
            &mut m,
            Input::Edited(edited(|s| s.permission_preset = PermissionPreset::Ask)),
        );
        assert_eq!(
            process_presets(&step(&mut m, usage())),
            [Some(PermissionPreset::FullAuto)]
        );
        let effects = step(
            &mut m,
            Input::Applied(Err(DriverError::RestartNeeded("set_permission_preset"))),
        );
        assert_eq!(
            main(effects.clone()),
            vec![Effect::DropDriver, Effect::Resume(SessionId::from("s0"))]
        );
        // The status of the stop can still name the old process; the
        // launch of the new process ends with its preset.
        assert_eq!(
            process_presets(&effects).last(),
            Some(&Some(PermissionPreset::Ask)),
            "{effects:?}"
        );
        step(&mut m, Input::Resumed(Ok(())));
        let effects = step(&mut m, ready());
        assert!(
            process_presets(&effects)
                .iter()
                .all(|preset| *preset == Some(PermissionPreset::Ask)),
            "{effects:?}"
        );
        assert_eq!(
            process_presets(&step(&mut m, usage())),
            [Some(PermissionPreset::Ask)]
        );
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
                    shell: None,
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
                // #311 (design-m4 13.1).
                Effect::DropHandoffNote,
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
                // #311 (design-m4 13.1).
                Effect::DropHandoffNote,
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

    // ---- M4 (`docs/design-m4.md`, section 6.3): the release of the API-key
    // route, case by case, with the real input orders ----

    fn key_ready(session: &str) -> Input {
        Input::Driver(DriverEvent::SessionReady {
            session_id: SessionId::from(session),
            route: Route::ApiKey,
        })
    }

    fn sub_ready(session: &str) -> Input {
        Input::Driver(DriverEvent::SessionReady {
            session_id: SessionId::from(session),
            route: Route::Subscription,
        })
    }

    fn route_changed(route: Route) -> Effect {
        Effect::RoomEvent(RoomEventKind::RouteChanged {
            member: MemberId::from(""),
            route,
        })
    }

    fn release(m: &mut Machine) -> Vec<Effect> {
        main(step(m, Input::ReleaseKeyRoute))
    }

    /// The effects of the release of an open session `s0`: the drop, then
    /// the resume with a new check of the route.
    fn released() -> Vec<Effect> {
        vec![Effect::DropDriver, Effect::Resume(SessionId::from("s0"))]
    }

    fn has(effects: &[Effect], check: impl Fn(&Effect) -> bool) -> bool {
        effects.iter().any(check)
    }

    fn starts_work(effect: &Effect) -> bool {
        matches!(
            effect,
            Effect::Claim(_)
                | Effect::Prompt(..)
                | Effect::PromptFirstTurn(..)
                | Effect::Compact(_)
                | Effect::PromptHandoff(_)
                | Effect::Apply { .. }
                | Effect::ClaimUrgent(_)
                | Effect::Steer(..)
        )
    }

    /// The effects up to the first `DropDriver` start no work.
    fn no_work_before_the_drop(effects: &[Effect]) {
        let drop = effects
            .iter()
            .position(|effect| *effect == Effect::DropDriver)
            .unwrap_or_else(|| panic!("no DropDriver in {effects:?}"));
        assert!(
            !effects[..drop].iter().any(starts_work),
            "work before the drop: {effects:?}"
        );
        assert!(
            !effects[drop..].iter().any(starts_work),
            "work after the drop, before the new launch: {effects:?}"
        );
    }

    /// An idle member on the open session `s0` whose driver is on the API
    /// key. Its claim `in-1` got no batch.
    fn idle_on_key() -> Machine {
        let mut setup = MachineSetup::with_session(Some(SessionId::from("s0")));
        setup.settings = settings();
        setup.capabilities.permission_requests = true;
        let mut m = Machine::with_setup(setup, counter());
        step(&mut m, Input::Begin);
        step(&mut m, Input::Resumed(Ok(())));
        let effects = main(step(&mut m, key_ready("s0")));
        assert_eq!(
            effects,
            vec![route_changed(Route::ApiKey), Effect::Claim(input(1))]
        );
        step(&mut m, Input::Claimed(input(1), None));
        assert_eq!(m.state(), MemberState::Idle);
        m
    }

    /// A member on the API key that runs the delivery turn `t2` of `in-2`.
    fn running_on_key() -> Machine {
        let mut m = idle_on_key();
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

    /// The new launch after a release completes on `route`: the member is
    /// `idle` and claims (or stays `held`).
    fn complete_relaunch(m: &mut Machine, route: Route) -> Vec<Effect> {
        step(m, Input::Resumed(Ok(())));
        main(step(
            m,
            Input::Driver(DriverEvent::SessionReady {
                session_id: SessionId::from("s0"),
                route,
            }),
        ))
    }

    /// P1-1 of the review of PR #338: each driver sends `SessionReady`
    /// before `start` returns, so the launch is complete only at `Started`.
    /// The gate must run there, before `PromptFirstTurn`. The new session
    /// never ran a turn, so the new launch is a `Start` again.
    #[test]
    fn the_gate_runs_before_the_first_turn_when_session_ready_comes_first() {
        let mut m = Machine::with_setup(MachineSetup::with_session(None), counter());
        step(&mut m, Input::Begin);
        assert!(release(&mut m).is_empty(), "a launch in flight waits");
        assert_eq!(
            main(step(&mut m, key_ready("s1"))),
            vec![route_changed(Route::ApiKey)]
        );
        let effects = main(step(&mut m, Input::Started(Ok(SessionId::from("s1")))));
        assert_eq!(effects, vec![Effect::DropDriver, Effect::Start]);
        assert_eq!(m.state(), MemberState::Starting);
        assert!(m.new_session.is_none());
        // The new launch on the subscription runs the first turn.
        assert!(main(step(&mut m, Input::Started(Ok(SessionId::from("s2"))))).is_empty());
        assert_eq!(
            main(step(&mut m, sub_ready("s2"))),
            vec![
                route_changed(Route::Subscription),
                Effect::PromptFirstTurn(input(1), FirstTurnKind::Plain)
            ]
        );
    }

    /// The other order: the result of `start` first, then `SessionReady`.
    #[test]
    fn the_gate_runs_before_the_first_turn_when_the_start_result_comes_first() {
        let mut m = Machine::with_setup(MachineSetup::with_session(None), counter());
        step(&mut m, Input::Begin);
        assert!(release(&mut m).is_empty());
        assert!(main(step(&mut m, Input::Started(Ok(SessionId::from("s1"))))).is_empty());
        let effects = main(step(&mut m, key_ready("s1")));
        assert_eq!(
            effects,
            vec![
                route_changed(Route::ApiKey),
                Effect::DropDriver,
                Effect::Start
            ]
        );
    }

    /// A resume: the gate runs before `idle` and the claim, in both orders.
    #[test]
    fn the_gate_runs_before_the_claim_after_a_resume() {
        for ready_first in [true, false] {
            let mut setup = MachineSetup::with_session(Some(SessionId::from("s0")));
            setup.settings = settings();
            let mut m = Machine::with_setup(setup, counter());
            step(&mut m, Input::Begin);
            assert!(release(&mut m).is_empty());
            let effects = if ready_first {
                step(&mut m, key_ready("s0"));
                main(step(&mut m, Input::Resumed(Ok(()))))
            } else {
                step(&mut m, Input::Resumed(Ok(())));
                main(step(&mut m, key_ready("s0")))
            };
            let effects: Vec<Effect> = effects
                .into_iter()
                .filter(|effect| !matches!(effect, Effect::RoomEvent(_)))
                .collect();
            assert_eq!(effects, released(), "ready first: {ready_first}");
            assert!(!has(&effects, starts_work));
        }
    }

    /// A launch in flight whose `SessionReady` comes on the subscription:
    /// the new driver is not on the key, and the first turn runs.
    #[test]
    fn a_launch_in_flight_that_ends_on_the_subscription_keeps_its_driver() {
        let mut m = Machine::with_setup(MachineSetup::with_session(None), counter());
        step(&mut m, Input::Begin);
        assert!(release(&mut m).is_empty());
        assert!(m.session.release_owed);
        // A new member on the subscription: no `RouteChanged`.
        assert!(main(step(&mut m, sub_ready("s1"))).is_empty());
        assert!(!m.session.release_owed);
        assert_eq!(
            main(step(&mut m, Input::Started(Ok(SessionId::from("s1"))))),
            vec![Effect::PromptFirstTurn(input(1), FirstTurnKind::Plain)]
        );
    }

    /// The `SessionReady` of the launch came on the subscription before the
    /// release: the flag is not set.
    #[test]
    fn a_launch_whose_session_ready_was_on_the_subscription_sets_no_flag() {
        let mut m = Machine::with_setup(MachineSetup::with_session(None), counter());
        step(&mut m, Input::Begin);
        step(&mut m, sub_ready("s1"));
        assert!(release(&mut m).is_empty());
        assert!(!m.session.release_owed);
        assert_eq!(
            main(step(&mut m, Input::Started(Ok(SessionId::from("s1"))))),
            vec![Effect::PromptFirstTurn(input(1), FirstTurnKind::Plain)]
        );
    }

    /// `idle` on the key: the drop in the step of the release, and a new
    /// launch. With the opt-in off the check gives the M1 error.
    #[test]
    fn an_idle_member_on_the_key_drops_its_driver_in_the_step() {
        let mut m = idle_on_key();
        let effects = step(&mut m, Input::ReleaseKeyRoute);
        // `SetStatus(starting)` comes before the drop (design 4.2).
        let status = effects
            .iter()
            .position(
                |effect| matches!(effect, Effect::SetStatus(s) if s.state == MemberState::Starting),
            )
            .unwrap_or_else(|| panic!("no SetStatus in {effects:?}"));
        let drop = effects
            .iter()
            .position(|effect| *effect == Effect::DropDriver)
            .unwrap_or_else(|| panic!("no DropDriver in {effects:?}"));
        assert!(status < drop);
        assert_eq!(main(effects), released());
        assert_eq!(m.state(), MemberState::Starting);
        assert!(!m.session.release_owed);
        // The new check refuses the key: the M1 error.
        step(
            &mut m,
            Input::ProviderFailed(crate::cli_env::ProviderError::NoSubscription {
                provider: crate::model::ProviderId::from("p"),
                name: "P".to_owned(),
                login_command: "p login".to_owned(),
                credential: crate::model::CredentialState::LoginNeeded,
            }),
        );
        assert_eq!(m.state(), MemberState::Error);
        assert_eq!(
            m.status().error.map(|e| e.kind),
            Some(MemberErrorKind::LoginNeeded)
        );
    }

    /// The route of the driver is already the subscription: nothing.
    #[test]
    fn a_driver_on_the_subscription_keeps_its_session() {
        let mut m = idle();
        assert!(release(&mut m).is_empty());
        assert!(!m.session.release_owed);
        assert_eq!(m.state(), MemberState::Idle);
        let mut m = running();
        assert!(release(&mut m).is_empty());
        let effects = complete(&mut m, "t2", 2);
        assert!(!effects.contains(&Effect::DropDriver), "{effects:?}");
        assert!(effects.contains(&Effect::Claim(input(3))), "{effects:?}");
    }

    /// `running`: the turn ends as normal (it was paid), then the drop in
    /// the same step, before the claim.
    #[test]
    fn a_running_turn_ends_then_the_driver_goes_before_the_claim() {
        let mut m = running_on_key();
        assert!(release(&mut m).is_empty());
        let effects = complete(&mut m, "t2", 2);
        let finish = effects
            .iter()
            .position(|effect| {
                *effect
                    == Effect::FinishInputs {
                        inputs: vec![input(2)],
                        turn: Some(TurnId::from("t2")),
                        outcome: InputOutcome::Done,
                    }
            })
            .unwrap_or_else(|| panic!("no finish in {effects:?}"));
        let drop = effects
            .iter()
            .position(|effect| *effect == Effect::DropDriver)
            .unwrap_or_else(|| panic!("no DropDriver in {effects:?}"));
        assert!(finish < drop, "{effects:?}");
        assert_eq!(effects[drop..], released());
        no_work_before_the_drop(&effects);
        // The new driver on the subscription claims.
        assert_eq!(
            complete_relaunch(&mut m, Route::Subscription),
            vec![route_changed(Route::Subscription), Effect::Claim(input(3))]
        );
    }

    /// `needs_approval`: a turn is open. The drop comes at its end.
    #[test]
    fn needs_approval_waits_for_the_end_of_the_turn() {
        let mut m = running_on_key();
        step(
            &mut m,
            Input::Driver(DriverEvent::PermissionRequest(Box::new(
                crate::drivers::PermissionRequest {
                    id: crate::model::PermissionId::from("p1"),
                    tool: "Bash".to_owned(),
                    input: serde_json::json!({}),
                    key: "p1".to_owned(),
                    note: None,
                    shell: None,
                },
            ))),
        );
        assert_eq!(m.state(), MemberState::NeedsApproval);
        assert!(!has(&release(&mut m), |e| *e == Effect::DropDriver));
        // Stop turn: the turn ends `Interrupted`, then the drop.
        step(&mut m, Input::StopTurn(StopBy::Human));
        let effects = main(step(
            &mut m,
            Input::Driver(DriverEvent::TurnCompleted {
                turn_id: TurnId::from("t2"),
                stop: StopReason::Interrupted,
                inputs: vec![input(2)],
            }),
        ));
        no_work_before_the_drop(&effects);
        assert!(effects.ends_with(&released()), "{effects:?}");
    }

    /// A claim in flight: the drop does not wait for the answer. The batch
    /// that comes after it goes back with no attempt, and no prompt goes to
    /// the old driver.
    #[test]
    fn a_claim_in_flight_returns_its_batch_after_the_drop() {
        let mut m = idle_on_key();
        assert_eq!(
            main(step(&mut m, Input::Wake)),
            vec![Effect::Claim(input(2))]
        );
        assert_eq!(release(&mut m), released());
        let effects = main(step(&mut m, Input::Claimed(input(2), Some(batch()))));
        assert_eq!(
            effects,
            vec![Effect::FinishInputs {
                inputs: vec![input(2)],
                turn: None,
                outcome: InputOutcome::Retry {
                    count_attempt: false
                },
            }]
        );
        // The new launch claims again, on the new driver.
        assert_eq!(
            complete_relaunch(&mut m, Route::ApiKey),
            vec![Effect::Claim(input(3))]
        );
    }

    /// A claim in flight while a launch is in flight (an exit with a claim
    /// open): the batch goes back, and the launch that ends on the key
    /// drops its driver before the claim.
    #[test]
    fn a_claim_in_flight_during_a_launch_never_reaches_the_key_driver() {
        let mut m = idle_on_key();
        step(&mut m, Input::Wake);
        // The process exits while the claim is open: an automatic restart.
        let effects = main(step(
            &mut m,
            Input::Driver(DriverEvent::Exited { code: Some(1) }),
        ));
        assert_eq!(effects, released());
        assert!(release(&mut m).is_empty());
        let effects = main(step(&mut m, Input::Claimed(input(2), Some(batch()))));
        assert!(!has(&effects, starts_work), "{effects:?}");
        assert!(effects.contains(&Effect::FinishInputs {
            inputs: vec![input(2)],
            turn: None,
            outcome: InputOutcome::Retry {
                count_attempt: false
            },
        }));
        step(&mut m, Input::Resumed(Ok(())));
        let effects = main(step(&mut m, key_ready("s0")));
        assert_eq!(effects, released());
    }

    /// A queued compaction or handoff at the end of the turn: the drop comes
    /// before the step; the step runs on the new driver.
    #[test]
    fn a_queued_context_step_waits_for_the_new_driver() {
        for request in [
            crate::model::ContextRequest::Compact { keep: None },
            crate::model::ContextRequest::Restart,
        ] {
            let mut m = running_on_key();
            m.capabilities.compact = true;
            step(
                &mut m,
                Input::Context {
                    request,
                    trigger: crate::model::ContextTrigger::Human,
                },
            );
            assert!(release(&mut m).is_empty());
            let effects = complete(&mut m, "t2", 2);
            no_work_before_the_drop(&effects);
            assert!(effects.ends_with(&released()), "{effects:?}");
            let effects = complete_relaunch(&mut m, Route::Subscription);
            assert!(
                has(&effects, |e| matches!(
                    e,
                    Effect::Compact(_) | Effect::PromptHandoff(_)
                )),
                "{effects:?}"
            );
        }
    }

    /// A compaction step that runs ends as normal; the drop comes at its
    /// end, before the claim.
    #[test]
    fn a_running_compaction_ends_then_the_driver_goes() {
        let mut m = idle_on_key();
        m.capabilities.compact = true;
        let effects = main(step(
            &mut m,
            Input::Context {
                request: crate::model::ContextRequest::Compact { keep: None },
                trigger: crate::model::ContextTrigger::Human,
            },
        ));
        assert!(
            has(&effects, |e| matches!(e, Effect::Compact(_))),
            "{effects:?}"
        );
        assert!(release(&mut m).is_empty());
        let effects = main(step(&mut m, Input::CompactDone(Ok(()))));
        no_work_before_the_drop(&effects);
        assert!(effects.ends_with(&released()), "{effects:?}");
    }

    /// An apply step that runs ends as normal; the drop comes at its end.
    #[test]
    fn a_running_apply_ends_then_the_driver_goes() {
        let mut m = idle_on_key();
        let effects = main(step(
            &mut m,
            Input::Edited(edited(|s| s.model = Some("model-b".to_owned()))),
        ));
        assert!(has(&effects, |e| matches!(e, Effect::Apply { .. })));
        assert!(release(&mut m).is_empty());
        let effects = main(step(&mut m, Input::Applied(Ok(()))));
        assert_eq!(effects, released());
    }

    /// A turn that the CLI started by itself (#195) runs on the old driver:
    /// it ends as normal, and the drop follows.
    #[test]
    fn a_turn_of_the_cli_ends_then_the_driver_goes() {
        let mut m = idle_on_key();
        step(
            &mut m,
            Input::Driver(DriverEvent::TurnStarted {
                turn_id: TurnId::from("c1"),
            }),
        );
        assert_eq!(m.state(), MemberState::Running);
        assert!(release(&mut m).is_empty());
        let effects = complete(&mut m, "c1", 9);
        no_work_before_the_drop(&effects);
        assert!(effects.ends_with(&released()), "{effects:?}");
    }

    /// The member state `held`: the drop at once. A hold of the room comes
    /// again from the hub at the next claim; a rate-limited hold stays over
    /// the new launch (#248).
    #[test]
    fn a_held_member_drops_its_driver_at_once() {
        for reason in [HoldReason::RoomPaused, HoldReason::RateLimited] {
            let mut m = idle_on_key();
            step(&mut m, Input::Wake);
            step(
                &mut m,
                Input::ClaimHeld(
                    input(2),
                    Hold {
                        reason,
                        until: Some(5_000),
                    },
                ),
            );
            assert_eq!(m.state(), MemberState::Held);
            assert_eq!(release(&mut m), released(), "{reason:?}");
            let effects = complete_relaunch(&mut m, Route::ApiKey);
            if reason == HoldReason::RateLimited {
                assert!(effects.is_empty(), "{effects:?}");
                assert_eq!(m.state(), MemberState::Held);
            } else {
                assert_eq!(effects, vec![Effect::Claim(input(3))]);
            }
        }
    }

    /// `error`: no turn and no step runs. With no driver the release does
    /// nothing; the next start (Retry) checks the route again.
    #[test]
    fn error_with_no_driver_does_nothing_and_retry_checks_again() {
        let mut m = idle_on_key();
        step(&mut m, Input::Wake);
        step(&mut m, Input::Claimed(input(2), Some(batch())));
        let effects = main(step(
            &mut m,
            Input::Prompted(input(2), Err(DriverError::LoginNeeded("x".into()))),
        ));
        assert!(effects.contains(&Effect::DropDriver), "{effects:?}");
        assert_eq!(m.state(), MemberState::Error);
        assert!(release(&mut m).is_empty());
        assert!(!m.session.release_owed);
        assert_eq!(
            main(step(&mut m, Input::Retry)),
            vec![Effect::Resume(SessionId::from("s0"))]
        );
    }

    /// #371: a release that waits for the end of a turn on the key, then a
    /// refused API key in that turn: the member stops in `error` with its
    /// own kind, the driver is dropped, and the owed release ends. Retry
    /// launches the session again with a new check of the route.
    #[test]
    fn a_refused_key_while_a_release_is_owed_drops_the_driver() {
        let mut m = running_on_key();
        assert!(release(&mut m).is_empty());
        assert!(m.session.release_owed);
        let effects = main(step(
            &mut m,
            Input::Driver(DriverEvent::Error {
                message: "refused".into(),
                kind: crate::drivers::ErrorKind::ApiKeyRefused,
                recoverable: false,
            }),
        ));
        assert!(effects.contains(&Effect::DropDriver), "{effects:?}");
        assert!(!has(&effects, starts_work), "{effects:?}");
        assert_eq!(m.state(), MemberState::Error);
        assert_eq!(
            m.status().error.map(|error| error.kind),
            Some(crate::model::MemberErrorKind::ApiKeyRefused)
        );
        assert!(!m.session.release_owed);
        assert!(release(&mut m).is_empty());
        assert_eq!(
            main(step(&mut m, Input::Retry)),
            vec![Effect::Resume(SessionId::from("s0"))]
        );
    }

    /// `error` with a call pending: `advance` drops the driver when the call
    /// ends, and nothing starts work on it.
    #[test]
    fn error_with_a_pending_call_drops_the_driver_at_its_end() {
        let mut m = idle_on_key();
        step(&mut m, Input::Edited(edited(|s| s.model = None)));
        step(
            &mut m,
            Input::Driver(DriverEvent::Error {
                message: "x".into(),
                kind: crate::drivers::ErrorKind::LoginNeeded,
                recoverable: false,
            }),
        );
        assert_eq!(m.state(), MemberState::Error);
        assert!(release(&mut m).is_empty());
        let effects = main(step(&mut m, Input::Applied(Ok(()))));
        assert_eq!(effects, vec![Effect::DropDriver]);
        assert_eq!(m.state(), MemberState::Error);
    }

    /// A stopped member and a member before `Begin` ignore the release.
    #[test]
    fn a_stopped_member_ignores_the_release() {
        let mut m = Machine::with_setup(MachineSetup::with_session(None), counter());
        assert!(release(&mut m).is_empty());
        let mut m = idle_on_key();
        step(&mut m, Input::Stop { end_session: false });
        assert!(release(&mut m).is_empty());
        assert!(!m.session.release_owed);
    }

    /// An exit after the flag: the automatic restart is a new launch with a
    /// new check; on the key the gate drops it again before the claim.
    #[test]
    fn an_exit_after_the_flag_drops_the_new_key_driver_too() {
        let mut m = running_on_key();
        assert!(release(&mut m).is_empty());
        let effects = main(step(
            &mut m,
            Input::Driver(DriverEvent::Exited { code: None }),
        ));
        assert!(effects.ends_with(&released()), "{effects:?}");
        assert!(m.session.release_owed);
        let effects = complete_relaunch(&mut m, Route::ApiKey);
        assert_eq!(effects, released());
        assert!(!m.session.release_owed);
    }

    // ---- M4 (section 6.3): `RouteChanged` ----

    /// The first `SessionReady` on `ApiKey` and a later one on
    /// `Subscription` give the event; a new member on `Subscription` and a
    /// restart of the actor on the same route give none.
    #[test]
    fn route_changed_comes_only_for_a_change() {
        let cases = [
            (None, Route::Subscription, None),
            (None, Route::ApiKey, Some(Route::ApiKey)),
            (Some(Route::ApiKey), Route::ApiKey, None),
            (
                Some(Route::ApiKey),
                Route::Subscription,
                Some(Route::Subscription),
            ),
            (Some(Route::Subscription), Route::Subscription, None),
            (
                Some(Route::Subscription),
                Route::ApiKey,
                Some(Route::ApiKey),
            ),
        ];
        for (last, route, event) in cases {
            let mut setup = MachineSetup::with_session(Some(SessionId::from("s0")));
            setup.last_route = last;
            let mut m = Machine::with_setup(setup, counter());
            step(&mut m, Input::Begin);
            let effects = step(
                &mut m,
                Input::Driver(DriverEvent::SessionReady {
                    session_id: SessionId::from("s0"),
                    route,
                }),
            );
            let events: Vec<Effect> = effects
                .iter()
                .filter(|effect| matches!(effect, Effect::RoomEvent(_)))
                .cloned()
                .collect();
            assert_eq!(
                events,
                event.map(route_changed).into_iter().collect::<Vec<_>>(),
                "{last:?} to {route:?}"
            );
            assert_eq!(m.status().route, Some(route));
            // Review of PR #341, P1-2: with the event, the stored status
            // gets the new route in the same step, after the event.
            let event_at = effects
                .iter()
                .position(|effect| matches!(effect, Effect::RoomEvent(_)));
            let status_at = effects.iter().position(
                |effect| matches!(effect, Effect::SetStatus(status) if status.route == Some(route)),
            );
            match event_at {
                Some(event_at) => assert!(
                    status_at.is_some_and(|status_at| status_at > event_at),
                    "{last:?} to {route:?}: {effects:?}"
                ),
                None => assert_eq!(status_at, None, "{last:?} to {route:?}: {effects:?}"),
            }
        }
    }

    /// Review of PR #341, P1-2: the gate drops the driver in `try_ready`, in
    /// `starting`, so it gives no `SetStatus` itself. The stored route still
    /// has `ApiKey` from the `SessionReady`, so the actor of a restart of
    /// the app gives no second "now uses your API key", and the event of the
    /// subscription follows at the next `SessionReady`.
    #[test]
    fn the_stored_route_follows_each_event_also_when_the_gate_drops_the_launch() {
        let mut m = Machine::with_setup(MachineSetup::with_session(None), counter());
        step(&mut m, Input::Begin);
        assert!(release(&mut m).is_empty());
        let effects = step(&mut m, key_ready("s1"));
        assert!(
            has(&effects, |effect| matches!(
                effect,
                Effect::SetStatus(status) if status.route == Some(Route::ApiKey)
            )),
            "{effects:?}"
        );
        let effects = main(step(&mut m, Input::Started(Ok(SessionId::from("s1")))));
        assert_eq!(effects, vec![Effect::DropDriver, Effect::Start]);
        // A restart of the actor here reads `ApiKey` from the stored status.
        let mut setup = MachineSetup::with_session(None);
        setup.last_route = Some(Route::ApiKey);
        let mut again = Machine::with_setup(setup, counter());
        step(&mut again, Input::Begin);
        let effects = step(&mut again, key_ready("s2"));
        assert!(
            !has(&effects, |effect| matches!(effect, Effect::RoomEvent(_))),
            "{effects:?}"
        );
        // In the first actor, the new launch on the subscription gives the
        // event and its status.
        let effects = step(&mut m, sub_ready("s3"));
        assert!(has(&effects, |effect| *effect
            == route_changed(Route::Subscription)));
        assert!(
            has(&effects, |effect| matches!(
                effect,
                Effect::SetStatus(status) if status.route == Some(Route::Subscription)
            )),
            "{effects:?}"
        );
    }

    // ---- #311 (section 13.1) ----

    /// A member in `error` with no open session row (a failed start).
    fn in_error_with_no_row() -> Machine {
        let mut m = Machine::with_setup(MachineSetup::with_session(None), counter());
        step(&mut m, Input::Begin);
        step(
            &mut m,
            Input::Started(Err(DriverError::LoginNeeded("x".into()))),
        );
        assert_eq!(m.state(), MemberState::Error);
        assert_eq!(m.open_session(), None);
        m
    }

    /// Review of PR #341, P3-1: a Start fresh whose first turn did not
    /// complete (`resume_kind` is `StartFresh`), then a restart with handoff.
    /// A failed drop that comes back while the new note is written is not
    /// sent again: it would clear the new note.
    #[test]
    fn a_failed_drop_during_the_write_of_a_handoff_note_is_not_sent_again() {
        let mut m = idle();
        m.resume_kind = Some(FirstTurnKind::StartFresh);
        m.call = Some(super::super::Call::EndHandoff);
        let effects = step(&mut m, Input::EffectFailed(Effect::DropHandoffNote));
        assert!(!effects.contains(&Effect::DropHandoffNote), "{effects:?}");
        // With no handoff write, the same failure goes again.
        m.call = None;
        let effects = step(&mut m, Input::EffectFailed(Effect::DropHandoffNote));
        assert!(effects.contains(&Effect::DropHandoffNote), "{effects:?}");
    }

    #[test]
    fn start_fresh_with_no_open_row_drops_the_waiting_note_first() {
        let mut m = in_error_with_no_row();
        let effects = main(step(&mut m, Input::StartFresh));
        assert_eq!(
            effects,
            vec![
                Effect::DropHandoffNote,
                Effect::Start,
                Effect::RoomEvent(RoomEventKind::Restarted {
                    member: MemberId::from(""),
                    reason: RestartReason::StartFresh,
                    trigger: None,
                }),
            ]
        );
    }

    /// A failed `DropHandoffNote` goes again while the first turn of the
    /// Start fresh did not complete, and not after it: a later handoff
    /// writes its own note.
    #[test]
    fn a_failed_drop_of_the_note_goes_again_until_the_first_turn_completed() {
        let mut m = in_error_with_no_row();
        step(&mut m, Input::StartFresh);
        let failed = || Input::EffectFailed(Effect::DropHandoffNote);
        assert_eq!(main(step(&mut m, failed())), vec![Effect::DropHandoffNote]);
        step(&mut m, Input::Started(Ok(SessionId::from("s1"))));
        step(&mut m, sub_ready("s1"));
        step(&mut m, Input::Prompted(input(1), Ok(TurnId::from("t1"))));
        step(
            &mut m,
            Input::Driver(DriverEvent::TurnStarted {
                turn_id: TurnId::from("t1"),
            }),
        );
        // The row of the new session is open, and not ready.
        assert_eq!(main(step(&mut m, failed())), vec![Effect::DropHandoffNote]);
        complete(&mut m, "t1", 1);
        assert_eq!(m.resume_kind, None);
        assert!(main(step(&mut m, failed())).is_empty());
    }

    // ---- #307 (section 13.2): the apply step ----

    /// A `TurnStarted` during an apply step is a turn of the CLI (the M1 row
    /// of issue #195): `BeginTurn` with no input. The step ends by its own
    /// result; the claim waits for the end of the turn.
    #[test]
    fn a_turn_of_the_cli_during_an_apply_step_is_recorded() {
        let mut m = idle();
        step(
            &mut m,
            Input::Edited(edited(|s| s.model = Some("model-b".to_owned()))),
        );
        let effects = main(step(
            &mut m,
            Input::Driver(DriverEvent::TurnStarted {
                turn_id: TurnId::from("c1"),
            }),
        ));
        assert_eq!(
            effects,
            vec![Effect::BeginTurn {
                turn: TurnId::from("c1"),
                input: None,
            }]
        );
        assert!(main(step(&mut m, Input::Applied(Ok(())))).is_empty());
        let effects = complete(&mut m, "c1", 9);
        assert_eq!(
            effects,
            vec![
                Effect::EndTurn {
                    turn: TurnId::from("c1"),
                    stop: StopReason::Completed,
                },
                Effect::Claim(input(2)),
            ]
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
