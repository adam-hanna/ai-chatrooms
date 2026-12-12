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
//! [`ApprovalHooks`] holds the state of this file in the actor.

use super::Actor;
use crate::drivers::{Decision, DriverError};
use crate::events::{EventSink, UiEvent};
use crate::model::{
    Approval, ApprovalId, ApprovalOwner, ApprovalRule, ApprovalState, ApprovalView, MemberId,
    NewApproval, PermissionId, PermissionLog, TurnEventKind, TurnId,
};
use crate::store::{Store, StoreError};
use crate::supervisor::machine::approval::STOP_REASON;
use crate::supervisor::machine::{Effect, Input, driver_error_name};

/// The "Always allow" rules of the member, for the machine. A failed read
/// gives no rule: each request then goes to the tray.
pub(super) async fn rules(store: &Store, member: &MemberId) -> Vec<ApprovalRule> {
    match store.approval_rules(member).await {
        Ok(rows) => rows.iter().map(ApprovalRule::from_approval).collect(),
        Err(error) => {
            tracing::warn!(%member, %error, "cannot read the Always allow rules; each request asks");
            Vec::new()
        }
    }
}

/// Startup: each open request ends (`docs/design-m3.md`, section 7.3, "App
/// quit and crash"), and the tray gets each closed row.
pub(crate) async fn close_stale(store: &Store, events: &dyn EventSink) {
    let rows = match store.supervisor().close_all_open_approvals().await {
        Ok(rows) => rows,
        Err(error) => {
            // The rows stay open in the tray. An answer to one reaches no
            // actor that knows it and gets `NotAnswerable`.
            tracing::warn!(%error, "cannot close the open requests of the last run");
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

/// The approval state of the actor.
#[derive(Debug, Default)]
pub(super) struct ApprovalHooks {}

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
    // The hooks keep no state of their own: the store holds the rows, and
    // the machine holds the requests.
    let ApprovalHooks {} = &actor.approval_hooks;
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
/// driver. A `Conflict` of the store sends no driver answer.
pub(super) async fn answer(
    actor: &mut Actor,
    id: PermissionId,
    decision: Decision,
    record: Option<(ApprovalId, ApprovalState, bool)>,
) {
    if let Some((approval, state, remember)) = &record {
        let reason = match &decision {
            Decision::Deny { reason } => reason.as_deref(),
            Decision::DenyAndStop => Some(STOP_REASON),
            Decision::Allow => None,
        };
        match actor
            .supervisor_store
            .answer_approval(approval, *state, *remember, reason)
            .await
        {
            Ok(row) => {
                actor.effect_ok("AnswerPermission");
                emit(actor, &row);
                if *remember {
                    // Section 7.2: the new rule goes into the machine now
                    // that its row exists. A failed or refused record gives
                    // no rule (review round 1 of PR #297, P2-1).
                    let rules = rules(&actor.ctx.store, &actor.member.id).await;
                    actor.ready.push_back(Input::RulesChanged(rules));
                }
            }
            Err(StoreError::Conflict(_)) => {
                // Section 7.3: the request ended before the answer.
                tracing::info!(member = %actor.id(), %approval, "the request ended before the answer; no answer goes to the agent");
                return;
            }
            Err(error) => {
                actor.effect_failed(
                    Effect::AnswerPermission {
                        id,
                        decision,
                        record,
                    },
                    &error,
                );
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
