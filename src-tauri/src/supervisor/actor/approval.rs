//! The approval effects of the member actor (`docs/design-m3.md`, sections
//! 7.2 to 7.5): [`open`] (`Effect::OpenApproval`), [`answer`]
//! (`Effect::AnswerPermission`), [`close`] (`Effect::CloseApprovals`), the
//! rules of the member at the start ([`rules`]), and [`close_stale`], which
//! the manager calls at startup before any actor starts.
//!
//! The actor writes the `approvals` rows through `SupervisorStore` and emits
//! `approval://changed` for each row that changed. [`transcript`] writes
//! the `permission` row of the transcript (`Effect::PermissionLog`,
//! section 7.5).
//!
//! The order of an answer (section 6.4): the record first, then the driver.
//! A `Conflict` of the store (the row is not open) sends no driver answer.
//! Another store failure gives the effect back to the machine, which opens
//! the request again. A failed driver call gives the effect back with no
//! record, and the machine sends it again: a repeat is harmless (section
//! 5.1). No log line holds a tool input, a key, a note or a reason.
//!
//! #577: the answer of the human gets `Ok` only when the store wrote its
//! record, with the rule of "Always allow" in the same row. A conflict gives
//! `NotAnswerable`, and another store failure gives `NotRecorded`. After
//! such a failure the machine opens the request again in the same step,
//! before the reply, with no back-off: the human is the retry.
//!
//! [`ApprovalHooks`] holds the state of this file in the actor.

use std::time::Duration;

use super::Actor;
use crate::drivers::{Decision, DriverError};
use crate::events::{EventSink, UiEvent};
use crate::model::{
    Approval, ApprovalId, ApprovalOwner, ApprovalRule, ApprovalState, ApprovalView, Member,
    NewApproval, NewRule, PermissionBy, PermissionId, PermissionLog, TurnEventKind, TurnId,
};
use crate::store::{Store, StoreError};
use crate::supervisor::SupervisorError;
use crate::supervisor::machine::{Effect, Input, driver_error_name};

/// The "Always allow" rules of the member, for the machine. A failed read
/// gives no rule: each request then goes to the tray.
///
/// M5 (`docs/design-m5.md`, section 10.1): a member with the launch rule of
/// the moderator ([`super::moderator_launch`]) gets no rule. The stored
/// rules of a replaced moderator of an earlier version stay in the store
/// with no effect.
pub(super) async fn rules(store: &Store, member: &Member) -> Vec<ApprovalRule> {
    if super::moderator_launch(member) {
        return Vec::new();
    }
    let member = &member.id;
    match store.approval_rules(member).await {
        Ok(rows) => rows.iter().map(ApprovalRule::from_approval).collect(),
        Err(error) => {
            tracing::warn!(%member, %error, "cannot read the Always allow rules; each request asks");
            Vec::new()
        }
    }
}

/// The tries of the startup close of the open requests. A failed write, for
/// example on a busy database, is tried again after a short wait (review of
/// PR #303: a row that stays `open` with no live request shows a request in
/// the tray that nobody can answer).
const CLOSE_STALE_TRIES: u32 = 4;

/// The wait before the first repeat of the startup close. It doubles at each
/// repeat.
const CLOSE_STALE_BACKOFF: Duration = Duration::from_millis(100);

/// The time limit of the whole startup close, with its repeats (AGENTS.md:
/// a startup step that waits for something outside the core has its own
/// time limit). One try can wait for the busy timeout of the store.
const CLOSE_STALE_LIMIT: Duration = Duration::from_secs(15);

/// Startup: each open request ends (`docs/design-m3.md`, section 7.3, "App
/// quit and crash"), and the tray gets each closed row.
pub(crate) async fn close_stale(store: &Store, events: &dyn EventSink) {
    let close = || async move { store.supervisor().close_all_open_approvals().await };
    let rows = match tokio::time::timeout(CLOSE_STALE_LIMIT, with_tries(close)).await {
        Ok(Ok(rows)) => rows,
        Ok(Err(error)) => {
            // The rows stay open in the tray. An answer to one reaches no
            // actor that knows it and gets `NotAnswerable`.
            tracing::warn!(%error, "cannot close the open requests of the last run");
            return;
        }
        Err(_) => {
            tracing::warn!(
                limit = ?CLOSE_STALE_LIMIT,
                "the close of the open requests of the last run did not end in its time limit"
            );
            return;
        }
    };
    if !rows.is_empty() {
        tracing::info!(
            count = rows.len(),
            "closed the open requests of the last run"
        );
    }
    for row in &rows {
        let owner = match store.approval_owner(&row.member_id).await {
            Ok(owner) => owner,
            Err(error) => {
                tracing::debug!(member = %row.member_id, %error, "cannot read the member of a closed request");
                None
            }
        };
        events.emit(UiEvent::ApprovalChanged(ApprovalView::from_approval(
            row, owner,
        )));
    }
}

/// Calls `call` until it succeeds, at most [`CLOSE_STALE_TRIES`] times, with
/// a wait of [`CLOSE_STALE_BACKOFF`] (doubled at each repeat) between two
/// tries. Returns the last error.
async fn with_tries<T, F, Fut>(mut call: F) -> Result<T, StoreError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T, StoreError>>,
{
    let mut delay = CLOSE_STALE_BACKOFF;
    let mut tries = 1;
    loop {
        match call().await {
            Ok(value) => return Ok(value),
            Err(error) if tries < CLOSE_STALE_TRIES => {
                tracing::warn!(%error, tries, "cannot close the open requests of the last run; the supervisor tries again");
                tokio::time::sleep(delay).await;
                delay = delay.saturating_mul(2);
                tries += 1;
            }
            Err(error) => return Err(error),
        }
    }
}

/// The approval state of the actor.
#[derive(Debug, Default)]
pub(super) struct ApprovalHooks {
    /// #577: the store did not write the record of an answer in this step.
    /// The step of `Input::Answer` gives it to the human as the reply, so
    /// that `Ok` tells that the store wrote the answer, and with "Always
    /// allow" also the rule. Each step clears it first.
    pub(super) failed_record: Option<SupervisorError>,
    /// The step of `Input::Answer` runs: a failed record of the answer goes
    /// to [`Self::reopen`], not to the back-off of `effect_failed`.
    pub(super) answering: bool,
    /// #577: the failed `AnswerPermission` of the human answer. The step
    /// gives it back to the machine at once, before the reply, so that the
    /// request is open again when the human sees the error.
    pub(super) reopen: Option<Effect>,
}

impl ApprovalHooks {
    /// #577: after a failed record of the human answer ([`Self::reopen`]),
    /// the step does not perform two later effects of the same step:
    /// - the `PermissionLog` of that answer (`by: human`): the agent got no
    ///   answer, so the transcript gets no decision row. The row comes only
    ///   with the answer that the store wrote (review round 2 of PR #588,
    ///   P2-A);
    /// - each `SetStatus`: the reopen in the same step sends the status
    ///   again (`needs_approval`), and the latest status wins. So the
    ///   member does not show `running` for a moment (P3-A).
    pub(super) fn skips(&self, effect: &Effect) -> bool {
        let Some(Effect::AnswerPermission {
            record: Some((approval, _, _)),
            ..
        }) = &self.reopen
        else {
            return false;
        };
        match effect {
            Effect::SetStatus(_) => true,
            Effect::PermissionLog { log, .. } => {
                log.by == PermissionBy::Human && log.approval.as_ref() == Some(approval)
            }
            _ => false,
        }
    }
}

/// Emits `approval://changed` for one row of the member, with the names
/// of the member and its room. The actor holds the rows of both; neither
/// name changes while the member is active.
fn emit(actor: &Actor, row: &Approval) {
    let owner = ApprovalOwner {
        member_name: actor.member.name.clone(),
        room_name: actor.room.name.clone(),
        cwd: actor.member.cwd.clone(),
    };
    actor
        .ctx
        .events
        .emit(UiEvent::ApprovalChanged(ApprovalView::from_approval(
            row,
            Some(owner),
        )));
}

/// `Effect::PermissionLog`: one `turn_events` row of the kind `permission`
/// in `turn` (section 7.5). The joined text of the transcript goes first,
/// so that the rows keep the order of the events. A failure goes to
/// `Effect::EffectFailed`.
pub(super) async fn transcript(actor: &mut Actor, turn: TurnId, log: PermissionLog) {
    actor.flush_text().await;
    let idx = actor.turn_log(&turn).next_idx;
    let payload = serde_json::json!({
        "approval": log.approval.as_ref().map(ApprovalId::as_str),
        "tool": &log.tool,
        "decision": log.decision.as_str(),
        "by": log.by.as_str(),
    });
    match actor
        .supervisor_store
        .append_turn_event(&turn, idx, TurnEventKind::Permission, &payload)
        .await
    {
        Ok(()) => {
            actor.turn_log(&turn).next_idx = idx.saturating_add(1);
            actor.effect_ok("PermissionLog");
        }
        Err(error) => actor.effect_failed(Effect::PermissionLog { turn, log }, &error),
    }
}

/// `Effect::OpenApproval`: writes the row with the IDs of the member and
/// its room, emits it, and gives `Input::ApprovalOpened`.
pub(super) async fn open(actor: &mut Actor, mut approval: NewApproval) {
    approval.member_id = actor.member.id.clone();
    approval.room_id = actor.room.id.clone();
    let id = approval.permission_id.clone();
    let result = match actor.supervisor_store.open_approval(&approval).await {
        Ok(row) => {
            actor.effect_ok("OpenApproval");
            emit(actor, &row);
            Ok(row.id)
        }
        Err(error) => {
            tracing::warn!(member = %actor.id(), %error, "cannot write a permission request; it is denied");
            Err(error)
        }
    };
    actor.ready.push_back(Input::ApprovalOpened(id, result));
}

/// `Effect::AnswerPermission`: writes `record` first, then answers the
/// driver. A `Conflict` of the store sends no driver answer. A record that
/// the store did not write sets [`ApprovalHooks::failed_record`] (#577).
pub(super) async fn answer(
    actor: &mut Actor,
    id: PermissionId,
    decision: Decision,
    record: Option<(ApprovalId, ApprovalState, Option<NewRule>)>,
) {
    if let Some((approval, state, rule)) = &record {
        let reason = match &decision {
            Decision::Deny { reason } => reason.as_deref(),
            // #459 (section 6.4): the reason names who stopped the turn.
            Decision::DenyAndStop => Some(actor.machine.stop_deny_reason()),
            Decision::Allow => None,
        };
        match actor
            .supervisor_store
            .answer_approval(approval, *state, rule.as_ref(), reason)
            .await
        {
            Ok(row) => {
                actor.effect_ok("AnswerPermission");
                emit(actor, &row);
                if rule.is_some() {
                    // Section 7.2: the new rule goes into the machine now
                    // that its row exists. A failed or refused record gives
                    // no rule (review round 1 of PR #297, P2-1).
                    let rules = rules(&actor.ctx.store, &actor.member).await;
                    actor.ready.push_back(Input::RulesChanged(rules));
                }
            }
            Err(StoreError::Conflict(_)) => {
                // Section 7.3: the request ended before the answer. #577:
                // the human gets `NotAnswerable`, not `Ok`.
                tracing::info!(member = %actor.id(), %approval, "the request ended before the answer; no answer goes to the agent");
                actor.approval_hooks.failed_record = Some(SupervisorError::NotAnswerable);
                return;
            }
            Err(error) => {
                // #577: the human gets `NotRecorded`, not `Ok`.
                actor.approval_hooks.failed_record = Some(SupervisorError::NotRecorded {
                    rule: rule.is_some(),
                });
                let effect = Effect::AnswerPermission {
                    id,
                    decision,
                    record,
                };
                if actor.approval_hooks.answering {
                    // The answer of the human: the machine opens the request
                    // again in this step (`Actor::step`). The human is the
                    // retry, so no back-off.
                    tracing::warn!(member = %actor.id(), %error, "the answer to a permission request was not recorded; the request is open again");
                    actor.approval_hooks.reopen = Some(effect);
                } else {
                    // Another answer (Stop turn): the machine opens the
                    // request again at the time of the repeat.
                    actor.effect_failed(effect, &error);
                }
                return;
            }
        }
    }
    let call_id = id.clone();
    let call_decision = decision.clone();
    match actor
        .side_call(move |driver| driver.answer_permission(call_id, call_decision))
        .await
    {
        Ok(()) => actor.effect_ok("AnswerPermission"),
        // The driver is gone: its exit closes the request.
        Err(error @ (DriverError::NoSession | DriverError::Exited { .. })) => {
            tracing::debug!(
                member = %actor.id(),
                error = driver_error_name(&error),
                "the answer to a permission request found no driver"
            );
        }
        Err(error) => actor.effect_failed(
            Effect::AnswerPermission {
                id,
                decision,
                record: None,
            },
            &driver_error_name(&error),
        ),
    }
}

/// `Effect::CloseApprovals`: `open` -> `closed`, and emits each row.
pub(super) async fn close(actor: &mut Actor, id: Option<PermissionId>) {
    let member = actor.member.id.clone();
    match actor
        .supervisor_store
        .close_approvals(&member, id.as_ref())
        .await
    {
        Ok(rows) => {
            actor.effect_ok("CloseApprovals");
            for row in &rows {
                emit(actor, row);
            }
        }
        Err(error) => actor.effect_failed(Effect::CloseApprovals(id), &error),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    /// Review of PR #303: a startup close that fails one time (for example
    /// on a busy database) is tried again and then closes the rows.
    #[tokio::test(start_paused = true)]
    async fn a_failed_startup_close_is_tried_again() {
        let calls = AtomicU32::new(0);
        let result = with_tries(|| async {
            if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                Err(StoreError::Conflict("busy".to_owned()))
            } else {
                Ok(7)
            }
        })
        .await;
        assert_eq!(result.ok(), Some(7));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    /// A close that always fails stops after its tries and gives the error.
    #[tokio::test(start_paused = true)]
    async fn a_startup_close_that_always_fails_stops_after_its_tries() {
        let calls = AtomicU32::new(0);
        let result: Result<(), StoreError> = with_tries(|| async {
            calls.fetch_add(1, Ordering::SeqCst);
            Err(StoreError::Conflict("busy".to_owned()))
        })
        .await;
        assert!(matches!(result, Err(StoreError::Conflict(_))));
        assert_eq!(calls.load(Ordering::SeqCst), CLOSE_STALE_TRIES);
    }

    /// The tries with their waits end before the time limit of the step, so
    /// a failure gives its own error and not the time limit (the busy
    /// timeout of the store comes on top in a real failure).
    #[test]
    fn the_waits_of_the_tries_fit_in_the_time_limit() {
        let waits: Duration = (0..CLOSE_STALE_TRIES - 1)
            .map(|index| CLOSE_STALE_BACKOFF * 2_u32.pow(index))
            .sum();
        assert!(waits < CLOSE_STALE_LIMIT);
    }
}
