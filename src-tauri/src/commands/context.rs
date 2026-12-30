//! Commands about the context of an agent (`docs/design-m3.md`, sections 8
//! and 13.1; PRD F5, 8.4, 8.5).
//!
//! Each command answers when the request is queued, not when it ran.
//! `Unsupported` and `NotRunning` give `invalid`. No log line holds the keep
//! text.
//!
//! The updater (`docs/design-updater.md`, section 7.1): while the hold on new
//! work is on ([`UpdateHold`]), `compact_member` and `restart_member` give
//! `invalid` with the text of `HubError::AppUpdating`, and the supervisor gets
//! no request. [`refuse_during_update`] is the one check, also for the
//! commands of `members.rs`.

use tauri::State;

use super::support::{hub_error, ready, supervisor_error};
use crate::error::CommandError;
use crate::hub::HubError;
use crate::hub::validate::check_keep_text;
use crate::model::{ContextRequest, ContextTrigger, MemberId};
use crate::state::{Core, CoreState, UpdateHold};

/// The updater (`docs/design-updater.md`, section 7.1): `invalid` with the
/// text of [`HubError::AppUpdating`] while the hold on new work is on. The
/// command reads the flag before it waits for the core, so a refusal is at
/// once. A command that read the flag just before the update service set it
/// still starts its work, and the service waits for it (section 7.1).
///
/// # Errors
///
/// Returns the [`CommandError`] of the refusal.
pub(super) fn refuse_during_update(
    hold: &UpdateHold,
    command: &'static str,
) -> Result<(), CommandError> {
    if hold.is_on() {
        return Err(hub_error(command, HubError::AppUpdating));
    }
    Ok(())
}

/// Compact the context of an agent, with the "what to keep" text.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn compact_member(
    core: State<'_, CoreState>,
    hold: State<'_, UpdateHold>,
    member_id: MemberId,
    keep: Option<String>,
) -> Result<(), CommandError> {
    refuse_during_update(&hold, "compact_member")?;
    compact_member_with(&*ready(&core, "compact_member").await?, member_id, keep).await
}

/// The body of [`compact_member`]. A keep text over
/// [`crate::hub::validate::MAX_KEEP_BYTES`] gives `invalid` with a text that
/// names the limit (`docs/design-m4.md`, section 13.3), and the supervisor
/// gets no request.
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn compact_member_with(
    core: &Core,
    member_id: MemberId,
    keep: Option<String>,
) -> Result<(), CommandError> {
    const COMMAND: &str = "compact_member";
    tracing::debug!(command = COMMAND, member = %member_id, "command");
    if let Some(text) = keep.as_deref() {
        check_keep_text(text)
            .map_err(|error| hub_error(COMMAND, HubError::InvalidSettings(error)))?;
    }
    core.supervisors()
        .context(
            member_id,
            ContextRequest::Compact { keep },
            ContextTrigger::Human,
        )
        .await
        .map_err(|error| supervisor_error(COMMAND, error))
}

/// Restart an agent with a handoff note.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn restart_member(
    core: State<'_, CoreState>,
    hold: State<'_, UpdateHold>,
    member_id: MemberId,
) -> Result<(), CommandError> {
    refuse_during_update(&hold, "restart_member")?;
    restart_member_with(&*ready(&core, "restart_member").await?, member_id).await
}

/// The body of [`restart_member`].
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn restart_member_with(core: &Core, member_id: MemberId) -> Result<(), CommandError> {
    const COMMAND: &str = "restart_member";
    tracing::debug!(command = COMMAND, member = %member_id, "command");
    core.supervisors()
        .context(member_id, ContextRequest::Restart, ContextTrigger::Human)
        .await
        .map_err(|error| supervisor_error(COMMAND, error))
}
