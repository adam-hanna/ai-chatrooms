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
//! the open requests, the answered requests of the running turn and
//! `resume_state`. Its `Debug` prints no tool input and no key.
//!
//! The rules of section 7.3:
//!
//! - A request whose `key` is the key of an "Always allow" rule gets `Allow`
//!   at once, with no tray row (decision 5: the exact action).
//! - Another request of a running turn opens a tray row (`OpenApproval`), and
//!   the member is `needs_approval` until no request stays open. Several
//!   requests can be open at one time.
//! - On each doubt the machine denies a request, and never allows it: a
//!   request with no turn, a request in the handoff request turn or in a
//!   compaction, a request whose row the store could not write, and a request
//!   after Stop turn (decision 13).
//! - An answer writes its record first, then answers the driver (the actor
//!   does both). A record that the store could not write keeps the request
//!   open, so that the human can answer it again.
//!
//! The `permission` rows of the transcript (section 7.5) go out as
//! `Effect::PermissionLog { turn, log }`: one for each request and one for
//! each answer or close, also for an answer by a rule or by the app.
//! [`Machine::permission_turn`] gives the turn of a request.

use std::fmt;

use super::{Effect, Machine, MachineSetup, SafeId};
use crate::drivers::{Decision, DriverEvent, PermissionRequest};
use crate::model::{
    ApprovalAnswer, ApprovalId, ApprovalRule, ApprovalState, MemberId, MemberState, NewApproval,
    PermissionBy, PermissionId, PermissionLog, RoomId, TurnId,
};
use crate::store::StoreError;
use crate::supervisor::SupervisorError;

/// The deny reason of a request in the handoff request turn or in a
/// compaction (section 7.3).
pub const HANDOFF_DENY_TEXT: &str = "Do not call a tool now. Reply with the handoff note only.";

/// The deny reason of a request whose row the store could not write
/// (section 7.3).
pub const RECORD_FAILED_TEXT: &str = "The app could not record this request.";

/// The reason in the row of a request that Stop turn denied (section 10.2).
pub const STOP_REASON: &str = "stopped by the human";

/// #459 (`docs/design-agent-view.md`, section 6.4): the reason in the row of
/// a request that a stop of the moderator denied.
pub const MODERATOR_STOP_REASON: &str = "stopped by the moderator";

/// M5 (`docs/design-m5.md`, section 10.1): the deny reason of each
/// permission request of the moderator.
pub const MODERATOR_DENY_REASON: &str = "The moderator does not edit files and does not run \
commands. Decide the messages that wait, and use the bus tools.";

/// One request of the driver in the running turn.
#[derive(Clone)]
struct Request {
    id: PermissionId,
    tool: String,
    /// The match key of an "Always allow" rule (section 7.2).
    key: String,
    turn: Option<TurnId>,
    /// The row of the tray: `None` until `ApprovalOpened(Ok)`, and for a
    /// request that has no row.
    approval: Option<ApprovalId>,
}

/// The approval state of the machine.
#[derive(Default)]
pub struct ApprovalPart {
    /// The "Always allow" rules of the member (section 7.2).
    rules: Vec<ApprovalRule>,
    /// The requests that wait for the human, oldest first.
    open: Vec<Request>,
    /// The requests of the running turn that got an answer. A failed answer
    /// goes back to `open` (a failed record) or is sent again (a failed
    /// driver call). The end of the turn clears the list.
    answered: Vec<Request>,
    /// The state before the first open request: `running` or `starting`.
    resume_state: Option<MemberState>,
    /// M5 (`docs/design-m5.md`, section 10.1): `MachineSetup::deny_requests`.
    /// [`Machine::on_request_denied`] reads it.
    deny_requests: bool,
}

impl fmt::Debug for ApprovalPart {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // No tool name, no key and no input: only counts and IDs.
        f.debug_struct("ApprovalPart")
            .field("rules", &self.rules.len())
            .field(
                "open",
                &self
                    .open
                    .iter()
                    .map(|request| SafeId(request.id.as_str()))
                    .collect::<Vec<_>>(),
            )
            .field("answered", &self.answered.len())
            .field("resume_state", &self.resume_state)
            .field("deny_requests", &self.deny_requests)
            .finish()
    }
}

impl ApprovalPart {
    /// The part of a new machine: the rules of the member.
    pub(super) fn new(setup: &MachineSetup) -> Self {
        Self {
            rules: setup.rules.clone(),
            deny_requests: setup.deny_requests,
            ..Self::default()
        }
    }

    /// The permission IDs of the open requests, for the property tests.
    #[cfg(test)]
    pub(super) fn open_ids(&self) -> Vec<PermissionId> {
        self.open.iter().map(|request| request.id.clone()).collect()
    }

    /// No request of a turn is known, for the property tests.
    #[cfg(test)]
    pub(super) fn is_empty(&self) -> bool {
        self.open.is_empty() && self.answered.is_empty() && self.resume_state.is_none()
    }

    /// A request of the running turn has this permission ID.
    fn knows(&self, id: &PermissionId) -> bool {
        self.open
            .iter()
            .chain(&self.answered)
            .any(|request| request.id == *id)
    }
}

impl Machine {
    /// A `PermissionRequest` or a `PermissionClosed` of the driver.
    pub(super) fn on_permission(&mut self, event: DriverEvent, out: &mut Vec<Effect>) {
        match event {
            DriverEvent::PermissionRequest(request) => self.on_request(*request, out),
            DriverEvent::PermissionClosed { id } => self.on_permission_closed(id, out),
            _ => Self::log(out, "a permission event is ignored"),
        }
    }

    /// The rows of section 7.3 for a `PermissionRequest`.
    fn on_request(&mut self, request: PermissionRequest, out: &mut Vec<Effect>) {
        let PermissionRequest {
            id,
            tool,
            input,
            key,
            note,
        } = request;
        let turn = self.permission_turn();
        let entry = Request {
            id: id.clone(),
            tool,
            key,
            turn: turn.clone(),
            approval: None,
        };
        if self.approval.knows(&id) {
            // A driver sends one request event for each ID (section 5.1).
            Self::log(
                out,
                format!(
                    "a second request event for {} is ignored",
                    SafeId(id.as_str())
                ),
            );
            return;
        }
        let handoff = self.turn.as_ref().is_some_and(|turn| turn.handoff);
        if handoff || self.state == MemberState::Compacting {
            Self::log(out, "a permission request in the handoff step is denied");
            self.deny_by_app(entry, Some(HANDOFF_DENY_TEXT), out);
            return;
        }
        let turn_runs = matches!(
            self.state,
            MemberState::Running | MemberState::Starting | MemberState::NeedsApproval
        ) && turn.is_some();
        if !turn_runs {
            Self::log(
                out,
                format!(
                    "a permission request in the state {} with no turn is denied",
                    self.state.as_str()
                ),
            );
            self.deny_by_app(entry, None, out);
            return;
        }
        if self.stop_asked() {
            // Decision 13: the human stopped this turn. A new request of the
            // turn gets the same answer as the requests at the stop. Its row
            // says `app`: the human did not see this request (section 10.2).
            Self::log(out, "a permission request after Stop turn is denied");
            out.push(Effect::AnswerPermission {
                id,
                decision: Decision::DenyAndStop,
                record: None,
            });
            self.permission_log(&entry, None, ApprovalState::Denied, PermissionBy::App, out);
            self.approval.answered.push(entry);
            return;
        }
        // M5 (`docs/design-m5.md`, section 10.1): the deny of each request
        // of the moderator, after the Stop turn check and before the rules.
        let Some(entry) = self.on_request_denied(entry, out) else {
            return;
        };
        if let Some(rule) = self
            .approval
            .rules
            .iter()
            .find(|rule| rule.match_key == entry.key)
        {
            // Section 7.2: the exact action has a rule. No tray row.
            let rule = rule.id.clone();
            out.push(Effect::AnswerPermission {
                id,
                decision: Decision::Allow,
                record: None,
            });
            self.permission_log(
                &entry,
                Some(rule),
                ApprovalState::Allowed,
                PermissionBy::Rule,
                out,
            );
            self.approval.answered.push(entry);
            return;
        }
        if self.state != MemberState::NeedsApproval {
            self.approval.resume_state = Some(self.state);
            self.state = MemberState::NeedsApproval;
        }
        // The machine does not know the IDs of its member and room: the actor
        // writes them into the row (`actor::approval::open`).
        out.push(Effect::OpenApproval(NewApproval {
            member_id: MemberId::from(""),
            room_id: RoomId::from(""),
            turn_id: turn,
            permission_id: id,
            tool: entry.tool.clone(),
            input_json: input.to_string(),
            match_key: entry.key.clone(),
            note,
        }));
        self.set_status(out);
        self.permission_log(&entry, None, ApprovalState::Open, PermissionBy::App, out);
        self.approval.open.push(entry);
    }

    /// M5 (`docs/design-m5.md`, section 10.1, check 3): with
    /// `deny_requests`, the request gets `Deny` with the reason of the
    /// moderator at once, with no tray row, no rule check and no change of
    /// the member state. Returns `None` when it answered the request, else
    /// gives the request back for the next checks.
    ///
    /// The answer is the deny of the app ([`Machine::deny_by_app`]): the
    /// transcript row has `by: app`, the request is in the answered list of
    /// the turn, and the state of the member does not change. No "Always
    /// allow" rule is read: the actor loads none for a moderator, and this
    /// check comes first.
    fn on_request_denied(&mut self, entry: Request, out: &mut Vec<Effect>) -> Option<Request> {
        if !self.approval.deny_requests {
            return Some(entry);
        }
        Self::log(out, "a permission request of the moderator is denied");
        self.deny_by_app(entry, Some(MODERATOR_DENY_REASON), out);
        None
    }

    /// Answers `Deny` for the app, with no tray row.
    fn deny_by_app(&mut self, entry: Request, reason: Option<&str>, out: &mut Vec<Effect>) {
        out.push(Effect::AnswerPermission {
            id: entry.id.clone(),
            decision: Decision::Deny {
                reason: reason.map(str::to_owned),
            },
            record: None,
        });
        self.permission_log(&entry, None, ApprovalState::Denied, PermissionBy::App, out);
        // A request with no turn has no end that clears the list.
        if entry.turn.is_some() {
            self.approval.answered.push(entry);
        }
    }

    /// `PermissionClosed`: the request ended with no answer.
    fn on_permission_closed(&mut self, id: PermissionId, out: &mut Vec<Effect>) {
        if let Some(index) = self
            .approval
            .open
            .iter()
            .position(|request| request.id == id)
        {
            let request = self.approval.open.remove(index);
            out.push(Effect::CloseApprovals(Some(id)));
            self.permission_log(
                &request,
                request.approval.clone(),
                ApprovalState::Closed,
                PermissionBy::App,
                out,
            );
            self.leave_needs_approval(out);
        } else if let Some(index) = self
            .approval
            .answered
            .iter()
            .position(|request| request.id == id)
        {
            // The answer came first; the close changes nothing.
            self.approval.answered.remove(index);
        } else {
            Self::log(
                out,
                format!(
                    "PermissionClosed for the unknown request {} is ignored",
                    SafeId(id.as_str())
                ),
            );
        }
    }

    /// The state goes back to `resume_state` when no request stays open.
    /// After Stop turn the member stays `needs_approval` until the end of the
    /// turn (section 10.2).
    fn leave_needs_approval(&mut self, out: &mut Vec<Effect>) {
        if self.approval.open.is_empty()
            && self.state == MemberState::NeedsApproval
            && !self.stop_asked()
        {
            self.state = self
                .approval
                .resume_state
                .take()
                .unwrap_or(MemberState::Running);
            self.set_status(out);
        }
    }

    /// The answer of the human to a request.
    pub(super) fn on_answer(
        &mut self,
        approval: ApprovalId,
        answer: ApprovalAnswer,
        out: &mut Vec<Effect>,
    ) {
        let Some(index) = self
            .approval
            .open
            .iter()
            .position(|request| request.approval.as_ref() == Some(&approval))
        else {
            // Section 7.3, "any other": the request ended, or its row is not
            // written yet. No driver answer.
            out.push(Effect::Reply(Err(SupervisorError::NotAnswerable)));
            return;
        };
        let request = self.approval.open.remove(index);
        let (decision, state, remember) = match answer {
            ApprovalAnswer::AllowOnce => (Decision::Allow, ApprovalState::Allowed, false),
            ApprovalAnswer::AlwaysAllow => (Decision::Allow, ApprovalState::Allowed, true),
            ApprovalAnswer::Deny { reason } => {
                (Decision::Deny { reason }, ApprovalState::Denied, false)
            }
        };
        // Section 7.2: an "Always allow" rule goes into the machine only when
        // the store has written it. The actor then reads the rules again
        // (`Input::RulesChanged`), so a rule with no row never allows a
        // request (review round 1 of PR #297, P2-1).
        out.push(Effect::AnswerPermission {
            id: request.id.clone(),
            decision,
            record: Some((approval.clone(), state, remember)),
        });
        if !self.approval.open.is_empty() || self.stop_asked() {
            // Section 7.3: `needs_approval` while a request stays open.
            self.set_status(out);
        }
        self.leave_needs_approval(out);
        self.permission_log(&request, Some(approval), state, PermissionBy::Human, out);
        self.approval.answered.push(request);
    }

    /// Stop turn in `needs_approval` (section 10.2, decision 13): each open
    /// request gets `DenyAndStop`, with the record `denied` when it has a
    /// row. The member stays `needs_approval` until the end of the turn.
    pub(super) fn deny_and_stop_open_requests(&mut self, out: &mut Vec<Effect>) {
        for request in std::mem::take(&mut self.approval.open) {
            let record = request
                .approval
                .clone()
                .map(|approval| (approval, ApprovalState::Denied, false));
            out.push(Effect::AnswerPermission {
                id: request.id.clone(),
                decision: Decision::DenyAndStop,
                record,
            });
            // #459: the human, or the app for a stop of the moderator.
            let by = self.stop_permission_by();
            self.permission_log(
                &request,
                request.approval.clone(),
                ApprovalState::Denied,
                by,
                out,
            );
            self.approval.answered.push(request);
        }
    }

    /// The result of `OpenApproval`.
    pub(super) fn on_approval_opened(
        &mut self,
        id: PermissionId,
        result: Result<ApprovalId, StoreError>,
        out: &mut Vec<Effect>,
    ) {
        let index = self
            .approval
            .open
            .iter()
            .position(|request| request.id == id && request.approval.is_none());
        match (index, result) {
            (Some(index), Ok(approval)) => self.approval.open[index].approval = Some(approval),
            (Some(index), Err(_)) => {
                // Section 7.3: deny what the app cannot show.
                let request = self.approval.open.remove(index);
                Self::log(
                    out,
                    format!(
                        "the row of the request {} could not be written; it is denied",
                        SafeId(id.as_str())
                    ),
                );
                out.push(Effect::AnswerPermission {
                    id,
                    decision: Decision::Deny {
                        reason: Some(RECORD_FAILED_TEXT.to_owned()),
                    },
                    record: None,
                });
                self.leave_needs_approval(out);
                self.permission_log(
                    &request,
                    None,
                    ApprovalState::Denied,
                    PermissionBy::App,
                    out,
                );
                self.approval.answered.push(request);
            }
            (None, Ok(_)) if !self.approval.open.iter().any(|request| request.id == id) => {
                // The request ended (or Stop turn denied it) before its row
                // was written: the row must not stay open in the tray.
                Self::log(
                    out,
                    format!(
                        "the request {} ended before its row was written; the row closes",
                        SafeId(id.as_str())
                    ),
                );
                out.push(Effect::CloseApprovals(Some(id)));
            }
            (None, _) => Self::log(out, "ApprovalOpened with no such request is ignored"),
        }
    }

    /// The rules of the member after a revoke.
    pub(super) fn on_rules(&mut self, rules: Vec<ApprovalRule>, out: &mut Vec<Effect>) {
        Self::log(
            out,
            format!("the member has {} Always allow rules", rules.len()),
        );
        self.approval.rules = rules;
    }

    /// Closes each open request of the member: the end of its turn, an exit,
    /// an error, `Stop` or `Shutdown`. Gives `CloseApprovals(None)` when a
    /// request of the turn is known, and the stop of the turn ends.
    ///
    /// The state goes back to `resume_state`, with one exception: a first
    /// turn (`starting`) keeps `needs_approval`. Each caller that ends a
    /// first turn sets the next state with its status (an automatic restart
    /// sets `starting` again only when the state is not `starting`), so the
    /// hub never keeps the state `needs_approval` after the end of the turn.
    /// Returns `true` when the state changed. The caller then sends the
    /// status, unless it sets the next state with its status directly
    /// after (review round 2 of PR #297).
    pub(super) fn close_approvals(&mut self, out: &mut Vec<Effect>) -> bool {
        let before = self.state;
        self.end_stop();
        let open = std::mem::take(&mut self.approval.open);
        let answered = std::mem::take(&mut self.approval.answered);
        if !open.is_empty() || !answered.is_empty() {
            // Also a row whose answer the store did not write stays open:
            // the store closes each open row of the member.
            out.push(Effect::CloseApprovals(None));
        }
        for request in &open {
            self.permission_log(
                request,
                request.approval.clone(),
                ApprovalState::Closed,
                PermissionBy::App,
                out,
            );
        }
        if self.state == MemberState::NeedsApproval {
            match self.approval.resume_state.take() {
                Some(MemberState::Starting) => {}
                other => self.state = other.unwrap_or(MemberState::Running),
            }
        }
        self.approval.resume_state = None;
        self.state != before
    }

    /// The turn of a request: the turn of the CLI that runs, else the turn of
    /// the prompt when it started. `None` when no turn runs.
    pub(super) fn permission_turn(&self) -> Option<TurnId> {
        self.cli_turn
            .clone()
            .or_else(|| self.turn.as_ref().and_then(|turn| turn.id.clone()))
    }

    /// One `permission` row of the transcript (section 7.5), when the request
    /// has a turn.
    fn permission_log(
        &self,
        request: &Request,
        approval: Option<ApprovalId>,
        decision: ApprovalState,
        by: PermissionBy,
        out: &mut Vec<Effect>,
    ) {
        if let Some(turn) = &request.turn {
            out.push(Effect::PermissionLog {
                turn: turn.clone(),
                log: PermissionLog {
                    approval,
                    tool: request.tool.clone(),
                    decision,
                    by,
                },
            });
        }
    }

    /// A failed `OpenApproval`, `AnswerPermission`, `CloseApprovals` or
    /// `PermissionLog`.
    pub(super) fn on_approval_effect_failed(&mut self, effect: Effect, out: &mut Vec<Effect>) {
        match effect {
            Effect::AnswerPermission {
                id,
                record: Some((approval, _, remember)),
                ..
            } => {
                // The store did not write the answer, so the driver got
                // none. The request opens again for the human (section 10.2).
                // A rule of the answer has no row, also when the request
                // ended meanwhile: it must not stay (review round 1 of PR
                // #297, P2-1).
                if remember {
                    self.approval.rules.retain(|rule| rule.id != approval);
                }
                let Some(index) = self
                    .approval
                    .answered
                    .iter()
                    .position(|request| request.id == id)
                else {
                    Self::log(out, "a failed answer of a request that ended is ignored");
                    return;
                };
                let request = self.approval.answered.remove(index);
                Self::log(
                    out,
                    format!(
                        "the answer to the request {} was not recorded; it is open again",
                        SafeId(id.as_str())
                    ),
                );
                if self.state != MemberState::NeedsApproval {
                    self.approval.resume_state = Some(self.state);
                    self.state = MemberState::NeedsApproval;
                }
                self.approval.open.push(request);
                self.set_status(out);
            }
            Effect::AnswerPermission {
                id,
                decision,
                record: None,
            } => {
                // The driver call failed. A repeat is harmless (section
                // 5.1), so the answer goes again while the turn runs.
                if self
                    .approval
                    .answered
                    .iter()
                    .any(|request| request.id == id)
                {
                    Self::log(out, "the answer to the driver failed; send it again");
                    out.push(Effect::AnswerPermission {
                        id,
                        decision,
                        record: None,
                    });
                } else {
                    Self::log(out, "a failed answer of a request that ended is ignored");
                }
            }
            Effect::CloseApprovals(id) => {
                // A close is idempotent, but a late close must not close a
                // newer request: send it again only when no request of the
                // same ID (or, for `None`, no request at all) is known.
                let safe = match &id {
                    Some(id) => !self.approval.knows(id),
                    None => self.approval.open.is_empty() && self.approval.answered.is_empty(),
                };
                if safe {
                    Self::log(out, "CloseApprovals failed; send it again");
                    out.push(Effect::CloseApprovals(id));
                } else {
                    Self::log(
                        out,
                        "CloseApprovals failed; a newer request is open, so the startup closes the row",
                    );
                }
            }
            // A record of the transcript: no state depends on it.
            Effect::PermissionLog { .. } => {
                Self::log(out, "PermissionLog failed; the record is lost")
            }
            _ => Self::log(out, "an approval effect failed; it is ignored"),
        }
    }
}

#[cfg(test)]
mod tests {
    //! The rows of section 7.3. The tests with the actor and the FakeDriver
    //! are in `tests/supervisor_approvals.rs`.

    use super::super::{Input, InputIdSource, step};
    use super::*;
    use crate::drivers::{Capabilities, StopReason};
    use crate::hub::{TurnBatch, TurnItem};
    use crate::model::StopBy;
    use crate::model::{InputId, MemberKind, MessageKind, Route, SessionId};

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

    fn setup(rules: Vec<ApprovalRule>, session: Option<&str>) -> MachineSetup {
        let mut setup = MachineSetup::with_session(session.map(SessionId::from));
        setup.capabilities = Capabilities {
            interrupt: true,
            permission_requests: true,
            ..Capabilities::default()
        };
        setup.rules = rules;
        setup
    }

    fn driver(event: DriverEvent) -> Input {
        Input::Driver(event)
    }

    fn request(id: &str, key: &str) -> Input {
        driver(DriverEvent::PermissionRequest(Box::new(
            PermissionRequest {
                id: PermissionId::from(id),
                tool: "Bash".to_owned(),
                input: serde_json::json!({ "command": key }),
                key: key.to_owned(),
                note: None,
            },
        )))
    }

    fn closed(id: &str) -> Input {
        driver(DriverEvent::PermissionClosed {
            id: PermissionId::from(id),
        })
    }

    fn opened(id: &str, approval: &str) -> Input {
        Input::ApprovalOpened(PermissionId::from(id), Ok(ApprovalId::from(approval)))
    }

    fn answer(approval: &str, answer: ApprovalAnswer) -> Input {
        Input::Answer {
            approval: ApprovalId::from(approval),
            answer,
        }
    }

    /// The effects with no `Log`.
    fn main(effects: Vec<Effect>) -> Vec<Effect> {
        effects
            .into_iter()
            .filter(|effect| !matches!(effect, Effect::Log(_)))
            .collect()
    }

    /// A member that runs the delivery turn `t1` of the input `in-1`.
    fn running(rules: Vec<ApprovalRule>) -> Machine {
        let mut m = Machine::with_setup(setup(rules, Some("s0")), counter());
        step(&mut m, Input::Begin);
        step(&mut m, Input::Resumed(Ok(())));
        step(
            &mut m,
            driver(DriverEvent::SessionReady {
                session_id: SessionId::from("s0"),
                route: Route::Subscription,
            }),
        );
        assert_eq!(m.state(), MemberState::Idle);
        step(&mut m, Input::Claimed(InputId::from("in-1"), Some(batch())));
        step(
            &mut m,
            Input::Prompted(InputId::from("in-1"), Ok(TurnId::from("t1"))),
        );
        step(
            &mut m,
            driver(DriverEvent::TurnStarted {
                turn_id: TurnId::from("t1"),
            }),
        );
        assert_eq!(m.state(), MemberState::Running);
        m
    }

    fn log(approval: Option<&str>, decision: ApprovalState, by: PermissionBy) -> Effect {
        Effect::PermissionLog {
            turn: TurnId::from("t1"),
            log: PermissionLog {
                approval: approval.map(ApprovalId::from),
                tool: "Bash".to_owned(),
                decision,
                by,
            },
        }
    }

    fn status_state(effects: &[Effect]) -> Option<MemberState> {
        effects.iter().rev().find_map(|effect| match effect {
            Effect::SetStatus(status) => Some(status.state),
            _ => None,
        })
    }

    fn rule(id: &str, key: &str) -> ApprovalRule {
        ApprovalRule {
            id: ApprovalId::from(id),
            tool: "Bash".to_owned(),
            match_key: key.to_owned(),
        }
    }

    #[test]
    fn row_a_request_with_no_rule_opens_a_tray_row() {
        let mut m = running(Vec::new());
        let effects = main(step(&mut m, request("p1", "ls")));
        assert_eq!(effects.len(), 3, "{effects:?}");
        let Effect::OpenApproval(new) = &effects[0] else {
            panic!("{effects:?}");
        };
        assert_eq!(new.permission_id, PermissionId::from("p1"));
        assert_eq!(new.turn_id, Some(TurnId::from("t1")));
        assert_eq!(new.match_key, "ls");
        assert_eq!(new.input_json, r#"{"command":"ls"}"#);
        assert_eq!(status_state(&effects), Some(MemberState::NeedsApproval));
        assert_eq!(
            effects[2],
            log(None, ApprovalState::Open, PermissionBy::App)
        );
        assert_eq!(m.state(), MemberState::NeedsApproval);
    }

    #[test]
    fn row_a_request_that_matches_a_rule_is_allowed_with_no_row() {
        for state in ["running", "needs_approval"] {
            let mut m = running(vec![rule("r1", "ls")]);
            if state == "needs_approval" {
                step(&mut m, request("p0", "rm"));
            }
            let before = m.state();
            let effects = main(step(&mut m, request("p1", "ls")));
            assert_eq!(
                effects,
                vec![
                    Effect::AnswerPermission {
                        id: PermissionId::from("p1"),
                        decision: Decision::Allow,
                        record: None,
                    },
                    log(Some("r1"), ApprovalState::Allowed, PermissionBy::Rule),
                ]
            );
            assert_eq!(m.state(), before);
        }
    }

    #[test]
    fn row_a_rule_matches_only_the_exact_key() {
        let mut m = running(vec![rule("r1", r#"{"command":"ls","tool":"Bash"}"#)]);
        let effects = main(step(
            &mut m,
            request("p1", r#"{"command":"ls -a","tool":"Bash"}"#),
        ));
        assert!(matches!(effects[0], Effect::OpenApproval(_)), "{effects:?}");
    }

    #[test]
    fn row_a_request_in_a_first_turn_goes_back_to_starting() {
        let mut m = Machine::with_setup(setup(Vec::new(), None), counter());
        step(&mut m, Input::Begin);
        step(&mut m, Input::Started(Ok(SessionId::from("n1"))));
        step(
            &mut m,
            driver(DriverEvent::SessionReady {
                session_id: SessionId::from("n1"),
                route: Route::Subscription,
            }),
        );
        step(
            &mut m,
            Input::Prompted(InputId::from("in-1"), Ok(TurnId::from("t1"))),
        );
        step(
            &mut m,
            driver(DriverEvent::TurnStarted {
                turn_id: TurnId::from("t1"),
            }),
        );
        assert_eq!(m.state(), MemberState::Starting);
        step(&mut m, request("p1", "ls"));
        assert_eq!(m.state(), MemberState::NeedsApproval);
        step(&mut m, opened("p1", "a1"));
        let effects = step(&mut m, answer("a1", ApprovalAnswer::AllowOnce));
        assert_eq!(m.state(), MemberState::Starting);
        assert_eq!(status_state(&effects), Some(MemberState::Starting));
        // The first turn completes: idle, as in M1.
        step(
            &mut m,
            driver(DriverEvent::TurnCompleted {
                turn_id: TurnId::from("t1"),
                stop: StopReason::Completed,
                inputs: vec![InputId::from("in-1")],
            }),
        );
        assert_eq!(m.state(), MemberState::Idle);
    }

    #[test]
    fn row_a_first_turn_that_ends_in_needs_approval_reaches_idle() {
        let mut m = Machine::with_setup(setup(Vec::new(), None), counter());
        step(&mut m, Input::Begin);
        step(&mut m, Input::Started(Ok(SessionId::from("n1"))));
        step(
            &mut m,
            driver(DriverEvent::SessionReady {
                session_id: SessionId::from("n1"),
                route: Route::Subscription,
            }),
        );
        step(
            &mut m,
            Input::Prompted(InputId::from("in-1"), Ok(TurnId::from("t1"))),
        );
        step(
            &mut m,
            driver(DriverEvent::TurnStarted {
                turn_id: TurnId::from("t1"),
            }),
        );
        step(&mut m, request("p1", "ls"));
        let effects = step(
            &mut m,
            driver(DriverEvent::TurnCompleted {
                turn_id: TurnId::from("t1"),
                stop: StopReason::Completed,
                inputs: vec![InputId::from("in-1")],
            }),
        );
        assert!(
            effects.contains(&Effect::CloseApprovals(None)),
            "{effects:?}"
        );
        assert_eq!(m.state(), MemberState::Idle);
        assert_eq!(status_state(&effects), Some(MemberState::Idle));
    }

    #[test]
    fn row_another_request_keeps_needs_approval_and_both_are_open() {
        let mut m = running(Vec::new());
        step(&mut m, request("p1", "ls"));
        let effects = main(step(&mut m, request("p2", "pwd")));
        assert!(matches!(effects[0], Effect::OpenApproval(_)), "{effects:?}");
        step(&mut m, opened("p1", "a1"));
        step(&mut m, opened("p2", "a2"));
        // The answer to one keeps the member `needs_approval`.
        let effects = main(step(&mut m, answer("a2", ApprovalAnswer::AllowOnce)));
        assert_eq!(status_state(&effects), Some(MemberState::NeedsApproval));
        assert_eq!(m.state(), MemberState::NeedsApproval);
        let effects = main(step(
            &mut m,
            answer(
                "a1",
                ApprovalAnswer::Deny {
                    reason: Some("no".to_owned()),
                },
            ),
        ));
        assert_eq!(
            effects,
            vec![
                Effect::AnswerPermission {
                    id: PermissionId::from("p1"),
                    decision: Decision::Deny {
                        reason: Some("no".to_owned())
                    },
                    record: Some((ApprovalId::from("a1"), ApprovalState::Denied, false)),
                },
                Effect::SetStatus(m.status()),
                log(Some("a1"), ApprovalState::Denied, PermissionBy::Human),
            ]
        );
        assert_eq!(m.state(), MemberState::Running);
    }

    #[test]
    fn row_always_allow_records_the_rule_and_the_next_request_uses_it() {
        let mut m = running(Vec::new());
        step(&mut m, request("p1", "ls"));
        step(&mut m, opened("p1", "a1"));
        let effects = main(step(&mut m, answer("a1", ApprovalAnswer::AlwaysAllow)));
        assert_eq!(
            effects[0],
            Effect::AnswerPermission {
                id: PermissionId::from("p1"),
                decision: Decision::Allow,
                record: Some((ApprovalId::from("a1"), ApprovalState::Allowed, true)),
            }
        );
        // The rule applies only when its row is written: the actor then
        // reads the rules again.
        let effects = main(step(&mut m, request("p2", "ls")));
        assert!(matches!(effects[0], Effect::OpenApproval(_)), "{effects:?}");
        step(&mut m, opened("p2", "a2"));
        step(&mut m, answer("a2", ApprovalAnswer::AllowOnce));
        step(&mut m, Input::RulesChanged(vec![rule("a1", "ls")]));
        let effects = main(step(&mut m, request("p4", "ls")));
        assert_eq!(
            effects[1],
            log(Some("a1"), ApprovalState::Allowed, PermissionBy::Rule)
        );
        // A revoke removes the rule.
        step(&mut m, Input::RulesChanged(Vec::new()));
        let effects = main(step(&mut m, request("p3", "ls")));
        assert!(matches!(effects[0], Effect::OpenApproval(_)), "{effects:?}");
    }

    #[test]
    fn row_the_handoff_turn_and_a_request_with_no_turn_are_denied_with_no_row() {
        let mut m = running(Vec::new());
        if let Some(turn) = m.turn.as_mut() {
            turn.handoff = true;
        }
        m.state = MemberState::Compacting;
        let effects = main(step(&mut m, request("p1", "ls")));
        assert_eq!(
            effects,
            vec![
                Effect::AnswerPermission {
                    id: PermissionId::from("p1"),
                    decision: Decision::Deny {
                        reason: Some(HANDOFF_DENY_TEXT.to_owned())
                    },
                    record: None,
                },
                log(None, ApprovalState::Denied, PermissionBy::App),
            ]
        );
        assert_eq!(m.state(), MemberState::Compacting);
        // An idle member runs no turn.
        let mut m = running(Vec::new());
        step(
            &mut m,
            driver(DriverEvent::TurnCompleted {
                turn_id: TurnId::from("t1"),
                stop: StopReason::Completed,
                inputs: vec![InputId::from("in-1")],
            }),
        );
        let effects = main(step(&mut m, request("p2", "ls")));
        assert_eq!(
            effects,
            vec![Effect::AnswerPermission {
                id: PermissionId::from("p2"),
                decision: Decision::Deny { reason: None },
                record: None,
            }]
        );
    }

    #[test]
    fn row_a_row_that_the_store_could_not_write_is_denied() {
        let mut m = running(Vec::new());
        step(&mut m, request("p1", "ls"));
        let effects = main(step(
            &mut m,
            Input::ApprovalOpened(
                PermissionId::from("p1"),
                Err(StoreError::Conflict("x".to_owned())),
            ),
        ));
        assert_eq!(
            effects[0],
            Effect::AnswerPermission {
                id: PermissionId::from("p1"),
                decision: Decision::Deny {
                    reason: Some(RECORD_FAILED_TEXT.to_owned())
                },
                record: None,
            }
        );
        assert_eq!(m.state(), MemberState::Running);
    }

    #[test]
    fn row_permission_closed_closes_the_row_and_leaves_needs_approval() {
        let mut m = running(Vec::new());
        step(&mut m, request("p1", "ls"));
        step(&mut m, opened("p1", "a1"));
        let effects = main(step(&mut m, closed("p1")));
        assert_eq!(
            effects,
            vec![
                Effect::CloseApprovals(Some(PermissionId::from("p1"))),
                log(Some("a1"), ApprovalState::Closed, PermissionBy::App),
                Effect::SetStatus(m.status()),
            ]
        );
        assert_eq!(m.state(), MemberState::Running);
        // An answer after the close: `NotAnswerable`, no driver answer.
        let effects = main(step(&mut m, answer("a1", ApprovalAnswer::AllowOnce)));
        assert_eq!(
            effects,
            vec![Effect::Reply(Err(SupervisorError::NotAnswerable))]
        );
    }

    #[test]
    fn row_the_end_of_the_turn_closes_each_open_request_first() {
        let mut m = running(Vec::new());
        step(&mut m, request("p1", "ls"));
        step(&mut m, opened("p1", "a1"));
        let effects = main(step(
            &mut m,
            driver(DriverEvent::TurnCompleted {
                turn_id: TurnId::from("t1"),
                stop: StopReason::Completed,
                inputs: vec![InputId::from("in-1")],
            }),
        ));
        assert_eq!(effects[0], Effect::CloseApprovals(None), "{effects:?}");
        assert_eq!(
            effects[1],
            log(Some("a1"), ApprovalState::Closed, PermissionBy::App)
        );
        assert_eq!(m.state(), MemberState::Idle);
        for end in [
            Input::Driver(DriverEvent::Exited { code: Some(1) }),
            Input::Stop { end_session: false },
            Input::Shutdown,
        ] {
            let mut m = running(Vec::new());
            step(&mut m, request("p1", "ls"));
            let effects = main(step(&mut m, end));
            assert_eq!(effects[0], Effect::CloseApprovals(None), "{effects:?}");
            assert_ne!(m.state(), MemberState::NeedsApproval);
        }
    }

    #[test]
    fn row_an_answer_in_another_state_is_not_answerable() {
        let mut m = running(Vec::new());
        let effects = main(step(&mut m, answer("a1", ApprovalAnswer::AllowOnce)));
        assert_eq!(
            effects,
            vec![Effect::Reply(Err(SupervisorError::NotAnswerable))]
        );
        // A request whose row is not written yet cannot be answered.
        step(&mut m, request("p1", "ls"));
        let effects = main(step(&mut m, answer("a1", ApprovalAnswer::AllowOnce)));
        assert_eq!(
            effects,
            vec![Effect::Reply(Err(SupervisorError::NotAnswerable))]
        );
    }

    #[test]
    fn a_row_written_after_the_request_ended_is_closed() {
        let mut m = running(Vec::new());
        step(&mut m, request("p1", "ls"));
        step(&mut m, closed("p1"));
        let effects = main(step(&mut m, opened("p1", "a1")));
        assert_eq!(
            effects,
            vec![Effect::CloseApprovals(Some(PermissionId::from("p1")))]
        );
    }

    #[test]
    fn a_failed_record_opens_the_request_again_and_removes_its_rule() {
        let mut m = running(Vec::new());
        step(&mut m, request("p1", "ls"));
        step(&mut m, opened("p1", "a1"));
        let effects = step(&mut m, answer("a1", ApprovalAnswer::AlwaysAllow));
        let failed = effects
            .into_iter()
            .find(|effect| matches!(effect, Effect::AnswerPermission { .. }))
            .unwrap();
        assert_eq!(m.state(), MemberState::Running);
        let effects = main(step(&mut m, Input::EffectFailed(failed)));
        assert_eq!(status_state(&effects), Some(MemberState::NeedsApproval));
        assert_eq!(m.state(), MemberState::NeedsApproval);
        // The rule is gone: a request with the same key asks again.
        let effects = main(step(&mut m, request("p2", "ls")));
        assert!(matches!(effects[0], Effect::OpenApproval(_)), "{effects:?}");
        // The human can answer the first request again.
        let effects = main(step(&mut m, answer("a1", ApprovalAnswer::AllowOnce)));
        assert!(
            matches!(effects[0], Effect::AnswerPermission { .. }),
            "{effects:?}"
        );
    }

    /// Review round 1 of PR #297, P2-1: the failed record of an Always allow
    /// answer arrives after the request closed. No rule allows the next
    /// request with the same key.
    #[test]
    fn a_failed_rule_record_after_the_close_leaves_no_rule() {
        let mut m = running(Vec::new());
        step(&mut m, request("p1", "ls"));
        step(&mut m, opened("p1", "a1"));
        let failed = step(&mut m, answer("a1", ApprovalAnswer::AlwaysAllow))
            .into_iter()
            .find(|effect| matches!(effect, Effect::AnswerPermission { .. }))
            .unwrap();
        step(&mut m, closed("p1"));
        step(&mut m, Input::EffectFailed(failed));
        let effects = main(step(&mut m, request("p2", "ls")));
        assert!(matches!(effects[0], Effect::OpenApproval(_)), "{effects:?}");
        // Also when a rule of the store came first.
        let mut m = running(Vec::new());
        step(&mut m, request("p1", "ls"));
        step(&mut m, opened("p1", "a1"));
        let failed = step(&mut m, answer("a1", ApprovalAnswer::AlwaysAllow))
            .into_iter()
            .find(|effect| matches!(effect, Effect::AnswerPermission { .. }))
            .unwrap();
        step(&mut m, Input::RulesChanged(vec![rule("a1", "ls")]));
        step(&mut m, closed("p1"));
        step(&mut m, Input::EffectFailed(failed));
        let effects = main(step(&mut m, request("p2", "ls")));
        assert!(matches!(effects[0], Effect::OpenApproval(_)), "{effects:?}");
    }

    /// The request after Stop turn: the human did not see it, so its row
    /// says `app` (section 10.2).
    #[test]
    fn a_request_after_stop_turn_is_denied_by_the_app() {
        let mut m = running(Vec::new());
        step(&mut m, Input::StopTurn(StopBy::Human));
        let effects = main(step(&mut m, request("p1", "ls")));
        assert_eq!(
            effects,
            vec![
                Effect::AnswerPermission {
                    id: PermissionId::from("p1"),
                    decision: Decision::DenyAndStop,
                    record: None,
                },
                log(None, ApprovalState::Denied, PermissionBy::App),
            ]
        );
    }

    /// M5 (`docs/design-m5.md`, section 10.1): a running member with
    /// `deny_requests` and these rules.
    fn running_moderator(rules: Vec<ApprovalRule>) -> Machine {
        let mut m = running(rules);
        m.approval.deny_requests = true;
        m
    }

    fn moderator_deny(id: &str) -> Vec<Effect> {
        vec![
            Effect::AnswerPermission {
                id: PermissionId::from(id),
                decision: Decision::Deny {
                    reason: Some(MODERATOR_DENY_REASON.to_owned()),
                },
                record: None,
            },
            log(None, ApprovalState::Denied, PermissionBy::App),
        ]
    }

    /// M5 (`docs/design-m5.md`, section 10.1, check 3): each request of the
    /// moderator gets `Deny` with the reason at once: no tray row, no status
    /// and no change of the state. The turn goes on and ends as usual.
    #[test]
    fn row_a_request_of_the_moderator_is_denied_at_once_with_no_row() {
        let mut m = running_moderator(Vec::new());
        for id in ["p1", "p2"] {
            let effects = main(step(&mut m, request(id, "touch note.txt")));
            assert_eq!(effects, moderator_deny(id));
            assert_eq!(m.state(), MemberState::Running);
        }
        // A close of the CLI after the answer changes nothing.
        assert!(main(step(&mut m, closed("p1"))).is_empty());
        let effects = main(step(
            &mut m,
            driver(DriverEvent::TurnCompleted {
                turn_id: TurnId::from("t1"),
                stop: StopReason::Completed,
                inputs: vec![InputId::from("in-1")],
            }),
        ));
        assert!(
            !effects
                .iter()
                .any(|effect| matches!(effect, Effect::OpenApproval(_))),
            "{effects:?}"
        );
        assert_eq!(m.state(), MemberState::Idle);
        assert!(m.approval.is_empty());
    }

    /// M5 (`docs/design-m5.md`, section 10.1, the order): the deny comes
    /// before the rules, so a rule with the key of the request allows
    /// nothing, also a rule that `RulesChanged` gives.
    #[test]
    fn row_a_rule_does_not_allow_a_request_of_the_moderator() {
        let mut m = running_moderator(vec![rule("r1", "ls")]);
        assert_eq!(
            main(step(&mut m, request("p1", "ls"))),
            moderator_deny("p1")
        );
        step(&mut m, Input::RulesChanged(vec![rule("r2", "pwd")]));
        assert_eq!(
            main(step(&mut m, request("p2", "pwd"))),
            moderator_deny("p2")
        );
    }

    /// M5 (`docs/design-m5.md`, section 10.1, the order): the handoff check
    /// and the Stop turn check come before the deny of the moderator.
    #[test]
    fn row_the_handoff_and_stop_turn_checks_come_before_the_deny_of_the_moderator() {
        let mut m = running_moderator(Vec::new());
        step(&mut m, Input::StopTurn(StopBy::Human));
        let effects = main(step(&mut m, request("p1", "ls")));
        assert_eq!(
            effects,
            vec![
                Effect::AnswerPermission {
                    id: PermissionId::from("p1"),
                    decision: Decision::DenyAndStop,
                    record: None,
                },
                log(None, ApprovalState::Denied, PermissionBy::App),
            ]
        );
        let mut m = running_moderator(Vec::new());
        if let Some(turn) = m.turn.as_mut() {
            turn.handoff = true;
        }
        m.state = MemberState::Compacting;
        let effects = main(step(&mut m, request("p2", "ls")));
        assert_eq!(
            effects[0],
            Effect::AnswerPermission {
                id: PermissionId::from("p2"),
                decision: Decision::Deny {
                    reason: Some(HANDOFF_DENY_TEXT.to_owned())
                },
                record: None,
            }
        );
    }

    /// The text of the deny reason is the text of `docs/design-m5.md`,
    /// section 10.1.
    #[test]
    fn the_moderator_deny_reason_is_the_text_of_the_design() {
        assert_eq!(
            MODERATOR_DENY_REASON,
            "The moderator does not edit files and does not run commands. Decide the \
             messages that wait, and use the bus tools."
        );
    }

    /// Review round 2 of PR #297: when a turn ends while the input of a
    /// prompt waits, the member stays `running`, and the status says so.
    #[test]
    fn the_end_of_a_turn_with_a_waiting_input_sends_the_running_status() {
        for prompt_returns_first in [false, true] {
            let mut m = Machine::with_setup(setup(Vec::new(), Some("s0")), counter());
            step(&mut m, Input::Begin);
            step(&mut m, Input::Resumed(Ok(())));
            step(
                &mut m,
                driver(DriverEvent::SessionReady {
                    session_id: SessionId::from("s0"),
                    route: Route::Subscription,
                }),
            );
            step(&mut m, Input::Claimed(InputId::from("in-1"), Some(batch())));
            // A turn of the CLI begins while the prompt waits (issue #195).
            step(
                &mut m,
                driver(DriverEvent::TurnStarted {
                    turn_id: TurnId::from("c1"),
                }),
            );
            if prompt_returns_first {
                // `prompt` gives another turn: `c1` is a turn of the CLI
                // (`end_cli_turn`), and the input waits for `t1`.
                step(
                    &mut m,
                    Input::Prompted(InputId::from("in-1"), Ok(TurnId::from("t1"))),
                );
            }
            step(&mut m, request("p1", "ls"));
            assert_eq!(m.state(), MemberState::NeedsApproval);
            let effects = main(step(
                &mut m,
                driver(DriverEvent::TurnCompleted {
                    turn_id: TurnId::from("c1"),
                    stop: StopReason::Completed,
                    inputs: Vec::new(),
                }),
            ));
            assert_eq!(m.state(), MemberState::Running);
            let statuses: Vec<_> = effects
                .iter()
                .filter(|effect| matches!(effect, Effect::SetStatus(_)))
                .collect();
            assert_eq!(
                statuses,
                vec![&Effect::SetStatus(m.status())],
                "{effects:?}"
            );
        }
        // A normal end sends one status (`idle`), not two.
        let mut m = running(Vec::new());
        step(&mut m, request("p1", "ls"));
        let effects = step(
            &mut m,
            driver(DriverEvent::TurnCompleted {
                turn_id: TurnId::from("t1"),
                stop: StopReason::Completed,
                inputs: vec![InputId::from("in-1")],
            }),
        );
        let statuses: Vec<_> = effects
            .iter()
            .filter(|effect| matches!(effect, Effect::SetStatus(_)))
            .collect();
        assert_eq!(
            statuses,
            vec![&Effect::SetStatus(m.status())],
            "{effects:?}"
        );
        assert_eq!(m.state(), MemberState::Idle);
    }

    #[test]
    fn a_failed_driver_answer_goes_again_until_the_turn_ends() {
        let mut m = running(Vec::new());
        step(&mut m, request("p1", "ls"));
        step(&mut m, opened("p1", "a1"));
        step(&mut m, answer("a1", ApprovalAnswer::AllowOnce));
        let failed = Effect::AnswerPermission {
            id: PermissionId::from("p1"),
            decision: Decision::Allow,
            record: None,
        };
        let effects = main(step(&mut m, Input::EffectFailed(failed.clone())));
        assert_eq!(effects, vec![failed.clone()]);
        step(
            &mut m,
            driver(DriverEvent::TurnCompleted {
                turn_id: TurnId::from("t1"),
                stop: StopReason::Completed,
                inputs: vec![InputId::from("in-1")],
            }),
        );
        assert!(main(step(&mut m, Input::EffectFailed(failed))).is_empty());
    }

    #[test]
    fn a_failed_close_goes_again_only_when_no_newer_request_is_known() {
        let mut m = running(Vec::new());
        let effects = main(step(
            &mut m,
            Input::EffectFailed(Effect::CloseApprovals(None)),
        ));
        assert_eq!(effects, vec![Effect::CloseApprovals(None)]);
        step(&mut m, request("p1", "ls"));
        for id in [None, Some(PermissionId::from("p1"))] {
            let effects = main(step(
                &mut m,
                Input::EffectFailed(Effect::CloseApprovals(id)),
            ));
            assert!(effects.is_empty(), "{effects:?}");
        }
    }

    #[test]
    fn debug_of_the_part_holds_no_tool_and_no_key() {
        let mut m = running(Vec::new());
        step(
            &mut m,
            driver(DriverEvent::PermissionRequest(Box::new(
                PermissionRequest {
                    id: PermissionId::from("p1"),
                    tool: "secret-tool".to_owned(),
                    input: serde_json::json!({ "command": "secret-input" }),
                    key: "secret-key".to_owned(),
                    note: Some("secret-note".to_owned()),
                },
            ))),
        );
        let text = format!("{m:?}");
        assert!(!text.contains("secret"), "{text}");
    }
}
