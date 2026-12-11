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
//! [`ApprovalHooks`] holds the state of this file in the actor.
//!
//! Wave 0 (#270) gives the stubs. Issue #278 writes them.

use super::Actor;
use crate::drivers::Decision;
use crate::events::EventSink;
use crate::model::{
    ApprovalId, ApprovalRule, ApprovalState, MemberId, NewApproval, PermissionId, PermissionLog,
    TurnId,
};
use crate::store::{Store, StoreError};
use crate::supervisor::machine::Input;

/// The "Always allow" rules of the member, for the machine. A failed read
/// gives no rule: each request then goes to the tray.
pub(super) async fn rules(store: &Store, member: &MemberId) -> Vec<ApprovalRule> {
    let _ = (store, member);
    Vec::new()
}

/// Startup: each open request ends (`docs/design-m3.md`, section 7.3, "App
/// quit and crash"), and the tray gets each closed row.
pub(crate) async fn close_stale(store: &Store, events: &dyn EventSink) {
    let _ = (store, events);
}

/// The approval state of the actor.
#[derive(Debug, Default)]
pub(super) struct ApprovalHooks {}

/// `Effect::PermissionLog`: one `turn_events` row of the kind `permission`
/// in `turn` (section 7.5). A failure goes to `Effect::EffectFailed`.
pub(super) async fn transcript(actor: &mut Actor, turn: TurnId, log: PermissionLog) {
    let _ = (turn, log, &actor.approval_hooks);
    tracing::debug!(member = %actor.id(), "the permission row is not built");
}

/// `Effect::OpenApproval`: writes the row, emits it, and gives
/// `Input::ApprovalOpened`.
pub(super) async fn open(actor: &mut Actor, approval: NewApproval) {
    actor.ready.push_back(Input::ApprovalOpened(
        approval.permission_id,
        Err(StoreError::NotImplemented),
    ));
}

/// `Effect::AnswerPermission`: writes `record` first, then answers the
/// driver. A `Conflict` of the store sends no driver answer.
pub(super) async fn answer(
    actor: &mut Actor,
    id: PermissionId,
    decision: Decision,
    record: Option<(ApprovalId, ApprovalState, bool)>,
) {
    if record.is_some() {
        tracing::debug!(member = %actor.id(), "an answer with a record is not built");
        return;
    }
    if let Err(error) = actor
        .side_call(move |driver| driver.answer_permission(id, decision))
        .await
    {
        tracing::debug!(
            member = %actor.id(),
            error = crate::supervisor::machine::driver_error_name(&error),
            "the answer to a permission request failed"
        );
    }
}

/// `Effect::CloseApprovals`: `open` -> `closed`, and emits each row.
pub(super) async fn close(actor: &mut Actor, id: Option<PermissionId>) {
    let _ = id;
    tracing::debug!(member = %actor.id(), "CloseApprovals is not built");
}
