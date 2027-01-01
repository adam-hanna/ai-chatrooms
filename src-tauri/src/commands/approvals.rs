//! Commands about permission requests and "Always allow" rules
//! (`docs/design-m3.md`, sections 7 and 13.1; PRD 4 F6, 11.7).
//!
//! Each command waits for the core and calls a plain function `<name>_with`
//! that takes the [`Core`]. The reads and the revoke of a rule call the store
//! directly (section 2); an answer goes to the supervisor. No log line holds a
//! tool input or a reason.

use tauri::State;

use super::support::{ready, store_error, supervisor_error};
use crate::error::CommandError;
use crate::events::DataPart;
use crate::model::{ApprovalAnswer, ApprovalId, ApprovalRuleView, ApprovalView, MemberId};
use crate::state::{Core, CoreState};
use crate::store::StoreError;

/// The open requests of all rooms, oldest first.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn list_approvals(core: State<'_, CoreState>) -> Result<Vec<ApprovalView>, CommandError> {
    list_approvals_with(&*ready(&core, "list_approvals").await?).await
}

/// The body of [`list_approvals`]: each row with the names of its member
/// and its room, and the working directory of the member.
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn list_approvals_with(core: &Core) -> Result<Vec<ApprovalView>, CommandError> {
    const COMMAND: &str = "list_approvals";
    tracing::debug!(command = COMMAND, "command");
    let store = core.store();
    let rows = store
        .open_approvals()
        .await
        .map_err(|error| store_error(COMMAND, error))?;
    let mut views = Vec::with_capacity(rows.len());
    for row in &rows {
        let owner = store
            .approval_owner(&row.member_id)
            .await
            .map_err(|error| store_error(COMMAND, error))?;
        views.push(ApprovalView::from_approval(row, owner));
    }
    Ok(views)
}

/// The answer of the human to a request.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn answer_approval(
    core: State<'_, CoreState>,
    approval_id: ApprovalId,
    answer: ApprovalAnswer,
) -> Result<(), CommandError> {
    answer_approval_with(
        &*ready(&core, "answer_approval").await?,
        approval_id,
        answer,
    )
    .await
}

/// The body of [`answer_approval`]. A request that ended gives `invalid`. An
/// answer that the store did not write gives `database` with a text for the
/// human (#577).
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn answer_approval_with(
    core: &Core,
    approval_id: ApprovalId,
    answer: ApprovalAnswer,
) -> Result<(), CommandError> {
    const COMMAND: &str = "answer_approval";
    tracing::debug!(command = COMMAND, approval = %approval_id, "command");
    // "Always allow" writes a rule (phone issue 0.2: `data://changed`). The
    // supervisor answers `Ok` only when the store wrote the answer with its
    // rule; else the error goes to the UI and no event goes (#577). A rule
    // comes only from an answer of the human, so a later rule comes with
    // its own command and its own event.
    let makes_rule = matches!(answer, ApprovalAnswer::AlwaysAllow { .. });
    core.supervisors()
        .answer_approval(approval_id, answer)
        .await
        .map_err(|error| supervisor_error(COMMAND, error))?;
    if makes_rule {
        core.data_changed(DataPart::ApprovalRules);
    }
    Ok(())
}

/// The "Always allow" rules of a member, for the Edit dialog.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn list_approval_rules(
    core: State<'_, CoreState>,
    member_id: MemberId,
) -> Result<Vec<ApprovalRuleView>, CommandError> {
    list_approval_rules_with(&*ready(&core, "list_approval_rules").await?, member_id).await
}

/// The body of [`list_approval_rules`].
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn list_approval_rules_with(
    core: &Core,
    member_id: MemberId,
) -> Result<Vec<ApprovalRuleView>, CommandError> {
    const COMMAND: &str = "list_approval_rules";
    tracing::debug!(command = COMMAND, member = %member_id, "command");
    let rows = core
        .store()
        .approval_rules(&member_id)
        .await
        .map_err(|error| store_error(COMMAND, error))?;
    Ok(rows.iter().map(ApprovalRuleView::from_approval).collect())
}

/// Removes an "Always allow" rule.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn revoke_approval_rule(
    core: State<'_, CoreState>,
    rule_id: ApprovalId,
) -> Result<(), CommandError> {
    revoke_approval_rule_with(&*ready(&core, "revoke_approval_rule").await?, rule_id).await
}

/// The body of [`revoke_approval_rule`]: writes `revoked_at`, then the actor
/// of the member reads its rules again.
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn revoke_approval_rule_with(
    core: &Core,
    rule_id: ApprovalId,
) -> Result<(), CommandError> {
    const COMMAND: &str = "revoke_approval_rule";
    tracing::debug!(command = COMMAND, rule = %rule_id, "command");
    let store = core.store();
    let Some(rule) = store
        .approval(&rule_id)
        .await
        .map_err(|error| store_error(COMMAND, error))?
    else {
        return Err(store_error(
            COMMAND,
            StoreError::NotFound(format!("rule {rule_id}")),
        ));
    };
    store
        .revoke_rule(&rule_id)
        .await
        .map_err(|error| store_error(COMMAND, error))?;
    core.data_changed(DataPart::ApprovalRules);
    core.supervisors().rules_changed(rule.member_id);
    Ok(())
}
