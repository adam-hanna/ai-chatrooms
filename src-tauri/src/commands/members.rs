//! Commands about members (`docs/design.md`, section 8.2;
//! `docs/design-m3.md`, sections 9.4, 10 and 13.1).
//!
//! Each command waits for the core and calls a plain function `<name>_with`
//! that takes the [`Core`]. Tests with no Tauri runtime (issue #75) call that
//! function.

use tauri::State;

use super::support::{hub_error, ready, store_error, supervisor_error};
use crate::error::{CommandError, ErrorKind};
use crate::model::{AgentSettings, Member, MemberId, MemberKind, MemberView, PermissionPreset};
use crate::state::{Core, CoreState};

/// Starts a member in the state `error` again.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn retry_member(
    core: State<'_, CoreState>,
    member_id: MemberId,
) -> Result<(), CommandError> {
    retry_member_with(&*ready(&core, "retry_member").await?, member_id).await
}

/// The body of [`retry_member`]. The supervisor decides if the member can
/// start again.
///
/// # Errors
///
/// Returns a [`CommandError`]. The kind is `not_found` when no agent runs for
/// the member, and `unavailable` when the supervisor stopped.
pub async fn retry_member_with(core: &Core, member_id: MemberId) -> Result<(), CommandError> {
    const COMMAND: &str = "retry_member";
    tracing::debug!(command = COMMAND, member = %member_id, "command");
    core.supervisors()
        .retry(member_id)
        .await
        .map_err(|error| supervisor_error(COMMAND, error))
}

/// Stop the running turn of an agent (`docs/design-m3.md`, section 10.2).
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn stop_turn(
    core: State<'_, CoreState>,
    member_id: MemberId,
) -> Result<(), CommandError> {
    stop_turn_with(&*ready(&core, "stop_turn").await?, member_id).await
}

/// The body of [`stop_turn`]. A member with no turn gives `invalid`.
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn stop_turn_with(core: &Core, member_id: MemberId) -> Result<(), CommandError> {
    const COMMAND: &str = "stop_turn";
    tracing::debug!(command = COMMAND, member = %member_id, "command");
    core.supervisors()
        .stop_turn(member_id)
        .await
        .map_err(|error| supervisor_error(COMMAND, error))
}

/// Start a new session for an agent in `error` (section 9.4).
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn start_fresh(
    core: State<'_, CoreState>,
    member_id: MemberId,
) -> Result<(), CommandError> {
    start_fresh_with(&*ready(&core, "start_fresh").await?, member_id).await
}

/// The body of [`start_fresh`].
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn start_fresh_with(core: &Core, member_id: MemberId) -> Result<(), CommandError> {
    const COMMAND: &str = "start_fresh";
    tracing::debug!(command = COMMAND, member = %member_id, "command");
    core.supervisors()
        .start_fresh(member_id)
        .await
        .map_err(|error| supervisor_error(COMMAND, error))
}

/// Replaces the settings of an agent (section 10.1).
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn edit_member(
    core: State<'_, CoreState>,
    member_id: MemberId,
    settings: AgentSettings,
) -> Result<MemberView, CommandError> {
    edit_member_with(&*ready(&core, "edit_member").await?, member_id, settings).await
}

/// The body of [`edit_member`]. The hub checks the settings.
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn edit_member_with(
    core: &Core,
    member_id: MemberId,
    settings: AgentSettings,
) -> Result<MemberView, CommandError> {
    const COMMAND: &str = "edit_member";
    tracing::debug!(command = COMMAND, member = %member_id, "command");
    core.hub()
        .edit_member(member_id, settings)
        .await
        .map_err(|error| hub_error(COMMAND, error))
}

/// The current settings of an agent, for the Edit dialog (section 10.1).
/// `MemberView` has no prompt, because `member://changed` sends the view at
/// each status change; the dialog reads the prompt with this command
/// (`docs/design-m3.md`, section 13.1).
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn get_member_settings(
    core: State<'_, CoreState>,
    member_id: MemberId,
) -> Result<AgentSettings, CommandError> {
    get_member_settings_with(&*ready(&core, "get_member_settings").await?, member_id).await
}

/// The body of [`get_member_settings`]. It reads the member row.
///
/// # Errors
///
/// Returns a [`CommandError`]: `not_found` for an unknown member, `invalid`
/// for a member that is not an agent.
pub async fn get_member_settings_with(
    core: &Core,
    member_id: MemberId,
) -> Result<AgentSettings, CommandError> {
    const COMMAND: &str = "get_member_settings";
    tracing::debug!(command = COMMAND, member = %member_id, "command");
    let member = core
        .store()
        .member(&member_id)
        .await
        .map_err(|error| store_error(COMMAND, error))?
        .ok_or_else(|| CommandError::new(ErrorKind::NotFound, "no such member"))?;
    settings_of(&member)
}

/// The editable settings of a member row. A member with no stored preset is
/// an agent of M1 or M2, which runs on Full auto (decision 8).
fn settings_of(member: &Member) -> Result<AgentSettings, CommandError> {
    if member.kind != MemberKind::Agent {
        return Err(CommandError::new(
            ErrorKind::Invalid,
            "only an agent has settings",
        ));
    }
    Ok(AgentSettings {
        role: member.role.clone(),
        prompt: member.prompt.clone(),
        model: member.model.clone(),
        effort: member.effort,
        permission_preset: member
            .permission_preset
            .unwrap_or(PermissionPreset::FullAuto),
        context_policy: member.context_policy,
        compact_threshold: member.compact_threshold,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{
        ContextPolicy, Effort, LaunchEnv, MemberState, MemberStatus, ProviderId, RoomId,
    };

    fn agent() -> Member {
        Member {
            id: MemberId::from("m1"),
            room_id: RoomId::from("r1"),
            name: "impl".into(),
            kind: MemberKind::Agent,
            role: "implementer".into(),
            is_moderator: false,
            provider: Some(ProviderId::from("p1")),
            model: Some("m".into()),
            effort: Some(Effort::High),
            prompt: "Fix the parser.\nKeep the tests.".into(),
            permission_preset: Some(PermissionPreset::Ask),
            launch_env: LaunchEnv::Native,
            cwd: Some("/repo".into()),
            status: MemberStatus {
                state: MemberState::Idle,
                error: None,
                route: None,
                hold: None,
                context: None,
                queued: None,
            },
            joined_seq: 0,
            removed_at: None,
            worktree_path: None,
            branch: None,
            catch_up: Default::default(),
            seen: Default::default(),
            context_policy: ContextPolicy::Restart,
            compact_threshold: 60,
            prompt_rev: 3,
            adopt_session: None,
        }
    }

    #[test]
    fn the_settings_hold_each_field_of_the_row() {
        let settings = settings_of(&agent()).unwrap();
        assert_eq!(
            settings,
            AgentSettings {
                role: "implementer".into(),
                prompt: "Fix the parser.\nKeep the tests.".into(),
                model: Some("m".into()),
                effort: Some(Effort::High),
                permission_preset: PermissionPreset::Ask,
                context_policy: ContextPolicy::Restart,
                compact_threshold: 60,
            }
        );
    }

    #[test]
    fn no_stored_preset_is_full_auto() {
        let member = Member {
            permission_preset: None,
            ..agent()
        };
        assert_eq!(
            settings_of(&member).unwrap().permission_preset,
            PermissionPreset::FullAuto
        );
    }

    #[test]
    fn the_human_has_no_settings() {
        let member = Member {
            kind: MemberKind::Human,
            ..agent()
        };
        assert_eq!(settings_of(&member).unwrap_err().kind, ErrorKind::Invalid);
    }
}
